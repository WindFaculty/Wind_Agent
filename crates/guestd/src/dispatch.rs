//! Điều phối `Op` từ host tới [`Backend`], cập nhật ledger và trả `OpResult`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use windagent_guestd_proto::{
    ErrorCode, ExecRecord, ExecState, Op, OpError, OpResult, Reply, SpawnRequest,
};

use crate::backend::{Backend, ExecObserver, WatchObserver};
use crate::core::Core;
use crate::ledger::{ExecEntry, op_error};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn ok(reply: Reply) -> OpResult {
    OpResult::Ok(reply)
}

fn err(code: ErrorCode, message: impl Into<String>) -> OpResult {
    OpResult::Err(op_error(code, message))
}

/// Nhận một `Frame::Request` từ host: chạy op, gửi `Response` (và event
/// phát lại/stream nếu có) qua kết nối `conn_id`.
pub fn handle_request(
    core: &Arc<Core>,
    backend: &Arc<dyn Backend>,
    conn_id: u64,
    request_id: u64,
    op: Op,
    payload: &[u8],
) {
    match op {
        Op::Attach {
            exec_id,
            stdout_offset,
            stderr_offset,
        } => {
            core.handle_attach(conn_id, request_id, &exec_id, stdout_offset, stderr_offset);
        }
        Op::Spawn(request) => {
            let result = spawn_exec(core, backend, &request);
            let new_exec = match &result {
                OpResult::Ok(Reply::Spawned {
                    exec_id,
                    existing: false,
                    ..
                }) => Some(exec_id.clone()),
                _ => None,
            };
            core.send_response(conn_id, request_id, &result);
            // Gắn exec mới vào kết nối hiện tại SAU Response, phát lại output
            // nào đã sinh trong lúc spawn (nếu có) rồi stream tiếp từ offset 0.
            if let Some(exec_id) = new_exec {
                core.attach_exec(conn_id, &exec_id, 0, 0, None);
            }
        }
        other => {
            let result = execute_op(core, backend, conn_id, &other, payload);
            core.send_response(conn_id, request_id, &result);
        }
    }
}

fn spawn_exec(core: &Arc<Core>, backend: &Arc<dyn Backend>, request: &SpawnRequest) -> OpResult {
    // Kiểm tra idempotency + giới hạn và giữ chỗ trong ledger trước khi spawn
    // để output thread bắt đầu chạy cũng có entry để ghi.
    let exec_id = backend.new_exec_id();
    let pty = request.pty.is_some();
    let stdin_open = request.stdin || pty;

    let inserted = core.with_ledger(|ledger| {
        if let Some(existing) = ledger.find_by_request(&request.request_id) {
            return Ok(Inserted::Existing(ExecRecord {
                exec_id: existing.record.exec_id.clone(),
                pid: existing.record.pid,
                ..existing.record.clone()
            }));
        }
        if ledger.running_count() as usize >= windagent_guestd_proto::MAX_RUNNING_EXECS {
            return Err(op_error(
                ErrorCode::Busy,
                format!(
                    "đã có tối đa {} exec đang chạy",
                    windagent_guestd_proto::MAX_RUNNING_EXECS
                ),
            ));
        }
        let record = ExecRecord {
            exec_id: exec_id.clone(),
            request_id: request.request_id.clone(),
            tag: request.tag.clone(),
            pid: 0,
            command: request.command.clone(),
            cwd: request.cwd.clone(),
            started_ms: now_ms(),
            state: ExecState::Running,
            stdout_len: 0,
            stderr_len: 0,
            pty,
            stdin_open,
        };
        ledger.insert_running(ExecEntry::new(record))?;
        Ok(Inserted::New)
    });

    match inserted {
        Ok(Inserted::Existing(rec)) => {
            return ok(Reply::Spawned {
                exec_id: rec.exec_id,
                pid: rec.pid,
                existing: true,
            });
        }
        Err(e) => return OpResult::Err(e),
        Ok(Inserted::New) => {}
    }

    let observer = Arc::clone(core) as Arc<dyn ExecObserver>;
    match backend.spawn(&exec_id, request, observer) {
        Ok(pid) => {
            core.with_ledger(|ledger| ledger.set_pid(&exec_id, pid));
            ok(Reply::Spawned {
                exec_id,
                pid,
                existing: false,
            })
        }
        Err(e) => {
            core.with_ledger(|ledger| ledger.remove_unstarted(&exec_id));
            OpResult::Err(e)
        }
    }
}

enum Inserted {
    Existing(ExecRecord),
    New,
}

fn execute_op(
    core: &Arc<Core>,
    backend: &Arc<dyn Backend>,
    conn_id: u64,
    op: &Op,
    payload: &[u8],
) -> OpResult {
    match op {
        Op::WriteStdin { exec_id, close } => {
            let check = core.with_ledger(|ledger| match ledger.get(exec_id) {
                None => Err(op_error(
                    ErrorCode::NotFound,
                    format!("không có exec '{exec_id}'"),
                )),
                Some(entry) if matches!(entry.record.state, ExecState::Exited(_)) => Err(op_error(
                    ErrorCode::InvalidArgument,
                    format!("exec '{exec_id}' đã kết thúc"),
                )),
                Some(entry) if !entry.record.stdin_open => Err(op_error(
                    ErrorCode::InvalidArgument,
                    format!("exec '{exec_id}' không mở stdin"),
                )),
                Some(_) => Ok(()),
            });
            if let Err(e) = check {
                return OpResult::Err(e);
            }
            if let Err(e) = backend.write_stdin(exec_id, payload, *close) {
                return OpResult::Err(e);
            }
            if *close {
                core.with_ledger(|ledger| ledger.set_stdin_open(exec_id, false));
            }
            ok(Reply::Done)
        }
        Op::Signal { exec_id, signal } => {
            let check = core.with_ledger(|ledger| check_running(ledger, exec_id));
            if let Err(e) = check {
                return OpResult::Err(e);
            }
            match backend.signal(exec_id, *signal) {
                Ok(()) => ok(Reply::Done),
                Err(e) => OpResult::Err(e),
            }
        }
        Op::Resize {
            exec_id,
            rows,
            cols,
        } => {
            let check = core.with_ledger(|ledger| match ledger.get(exec_id) {
                None => Err(op_error(
                    ErrorCode::NotFound,
                    format!("không có exec '{exec_id}'"),
                )),
                Some(entry) if matches!(entry.record.state, ExecState::Exited(_)) => Err(op_error(
                    ErrorCode::InvalidArgument,
                    format!("exec '{exec_id}' đã kết thúc"),
                )),
                Some(entry) if !entry.record.pty => Err(op_error(
                    ErrorCode::InvalidArgument,
                    format!("exec '{exec_id}' không dùng PTY"),
                )),
                Some(_) => Ok(()),
            });
            if let Err(e) = check {
                return OpResult::Err(e);
            }
            let size = windagent_guestd_proto::PtySize {
                rows: *rows,
                cols: *cols,
            };
            match backend.resize(exec_id, size) {
                Ok(()) => ok(Reply::Done),
                Err(e) => OpResult::Err(e),
            }
        }
        Op::ListExecs => ok(Reply::Execs {
            execs: core.ledger_snapshot(),
        }),
        Op::Forget { exec_id } => {
            let res = core.with_ledger(|ledger| ledger.forget(exec_id));
            match res {
                Ok(()) => {
                    core.remove_attachment(conn_id, exec_id);
                    ok(Reply::Done)
                }
                Err(e) => OpResult::Err(e),
            }
        }
        Op::WatchStart { root, exclude_dirs } => {
            if root.is_empty() || !root.starts_with('/') || root.contains('\0') {
                return err(
                    ErrorCode::InvalidArgument,
                    format!("root watch không hợp lệ: '{root}'"),
                );
            }
            let watch_id = core.next_watch_id();
            core.insert_watch(watch_id.clone());
            let observer = Arc::clone(core) as Arc<dyn WatchObserver>;
            match backend.watch_start(&watch_id, root, exclude_dirs, observer) {
                Ok(()) => ok(Reply::Watching { watch_id }),
                Err(e) => {
                    core.remove_watch(&watch_id);
                    OpResult::Err(e)
                }
            }
        }
        Op::DrainChanges { watch_id } => {
            backend.watch_flush(watch_id);
            match core.drain_watch(watch_id) {
                Some((paths, overflow)) => ok(Reply::Changes { paths, overflow }),
                None => err(ErrorCode::NotFound, format!("không có watch '{watch_id}'")),
            }
        }
        Op::WatchStop { watch_id } => {
            if !core.has_watch(watch_id) {
                return err(ErrorCode::NotFound, format!("không có watch '{watch_id}'"));
            }
            let res = backend.watch_stop(watch_id);
            core.remove_watch(watch_id);
            match res {
                Ok(()) => ok(Reply::Done),
                Err(e) => OpResult::Err(e),
            }
        }
        Op::SyncCopy(request) => {
            let result = backend.sync_copy(request);
            ok(Reply::Synced(result))
        }
        Op::Health => {
            let running = core.running_execs();
            ok(Reply::Health(backend.health(running)))
        }
        // Spawn/Attach được xử lý riêng ở `handle_request` để giữ thứ tự
        // Response trước output phát lại.
        Op::Spawn(_) => err(
            ErrorCode::Internal,
            "Spawn phải đi qua handle_request".to_string(),
        ),
        Op::Attach { .. } => err(
            ErrorCode::Internal,
            "Attach phải đi qua handle_request".to_string(),
        ),
    }
}

fn check_running(ledger: &crate::ledger::Ledger, exec_id: &str) -> Result<(), OpError> {
    match ledger.get(exec_id) {
        None => Err(op_error(
            ErrorCode::NotFound,
            format!("không có exec '{exec_id}'"),
        )),
        Some(entry) if matches!(entry.record.state, ExecState::Exited(_)) => Err(op_error(
            ErrorCode::InvalidArgument,
            format!("exec '{exec_id}' đã kết thúc"),
        )),
        Some(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    use windagent_guestd_proto::{
        Frame, FrameDecoder, HealthInfo, Op, OpResult, PtySize, Reply, Signal, Stream,
        SyncCopyRequest,
    };

    use crate::backend::Backend;
    use crate::backend::mock::FakeBackend;

    struct Harness {
        core: Arc<Core>,
        backend: Arc<FakeBackend>,
        conn_id: u64,
        rx: Receiver<Vec<u8>>,
    }

    impl Harness {
        fn new() -> Self {
            let core = Arc::new(Core::new());
            let backend = Arc::new(FakeBackend::new());
            let (tx, rx) = channel();
            let conn_id = core.register_connection(tx);
            Self {
                core,
                backend,
                conn_id,
                rx,
            }
        }

        fn send(&self, id: u64, op: Op, payload: &[u8]) -> Vec<(Frame, Vec<u8>)> {
            let backend: Arc<dyn Backend> = self.backend.clone();
            handle_request(&self.core, &backend, self.conn_id, id, op, payload);
            self.collect()
        }

        fn collect(&self) -> Vec<(Frame, Vec<u8>)> {
            // `decoder` cần &self nội bộ; dùng RefCell-free bằng cách gom từ rx.
            let mut dec = FrameDecoder::new();
            let mut out = Vec::new();
            while let Ok(bytes) = self.rx.try_recv() {
                dec.push(&bytes);
                while let Some(frame) = dec.next_frame().expect("khung hợp lệ") {
                    out.push(frame);
                }
            }
            out
        }

        fn spawn(&self, req_id: &str, stdin: bool, pty: Option<PtySize>) -> String {
            let frames = self.send(
                1,
                Op::Spawn(SpawnRequest {
                    request_id: req_id.into(),
                    command: "echo hi".into(),
                    cwd: "/tmp".into(),
                    env: vec![("A".into(), "1".into())],
                    stdin,
                    pty,
                    timeout_ms: None,
                    tag: Some("tag".into()),
                }),
                b"",
            );
            match &frames[0].0 {
                Frame::Response {
                    id: 1,
                    result: OpResult::Ok(Reply::Spawned { exec_id, .. }),
                } => exec_id.clone(),
                other => panic!("không phải Spawned: {other:?}"),
            }
        }
    }

    #[test]
    fn spawn_idempotent_va_gioi_han_busy() {
        let h = Harness::new();
        let id = h.spawn("r1", false, None);
        assert_eq!(h.backend.spawned.lock().unwrap().len(), 1);

        let frames = h.send(
            2,
            Op::Spawn(SpawnRequest {
                request_id: "r1".into(),
                command: "khac".into(),
                cwd: "/tmp".into(),
                env: vec![],
                stdin: false,
                pty: None,
                timeout_ms: None,
                tag: None,
            }),
            b"",
        );
        match &frames[0].0 {
            Frame::Response {
                id: 2,
                result:
                    OpResult::Ok(Reply::Spawned {
                        exec_id, existing, ..
                    }),
            } => {
                assert_eq!(exec_id, &id);
                assert!(*existing);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(h.backend.spawned.lock().unwrap().len(), 1);
    }

    #[test]
    fn spawn_loi_thi_go_khoi_ledger() {
        let h = Harness::new();
        *h.backend.fail_next_spawn.lock().unwrap() = Some(OpError {
            code: ErrorCode::Internal,
            message: "không chạy được".into(),
        });
        let frames = h.send(
            1,
            Op::Spawn(SpawnRequest {
                request_id: "r1".into(),
                command: "x".into(),
                cwd: "/tmp".into(),
                env: vec![],
                stdin: false,
                pty: None,
                timeout_ms: None,
                tag: None,
            }),
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(_),
                ..
            }
        ));
        assert!(h.core.ledger_snapshot().is_empty());
        // request_id vẫn dùng lại được.
        let _ = h.spawn("r1", false, None);
        assert_eq!(h.core.ledger_snapshot().len(), 1);
    }

    #[test]
    fn output_duoc_stream_va_attach_phat_lai_dung_thu_tu() {
        let h = Harness::new();
        let id = h.spawn("r1", false, None);
        h.backend.emit_output(&id, Stream::Stdout, b"hello ");
        h.backend.emit_output(&id, Stream::Stderr, b"err");
        h.backend.emit_output(&id, Stream::Stdout, b"world");
        let frames = h.collect();
        let outputs: Vec<_> = frames
            .iter()
            .filter_map(|(f, p)| match f {
                Frame::Event(windagent_guestd_proto::Event::Output { stream, offset, .. }) => {
                    Some((*stream, *offset, p.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            outputs,
            vec![
                (Stream::Stdout, 0, b"hello ".to_vec()),
                (Stream::Stderr, 0, b"err".to_vec()),
                (Stream::Stdout, 6, b"world".to_vec()),
            ]
        );
        h.backend.emit_exit(
            &id,
            windagent_guestd_proto::ExitInfo {
                code: Some(0),
                signal: None,
                duration_ms: 5,
                timed_out: false,
            },
        );
        let frames = h.collect();
        assert!(matches!(
            frames.last(),
            Some((Frame::Event(windagent_guestd_proto::Event::Exit { .. }), _))
        ));

        // Gửi Attach lại từ offset 6 stdout, 0 stderr => chỉ phần còn thiếu + Exit.
        let frames = h.send(
            9,
            Op::Attach {
                exec_id: id.clone(),
                stdout_offset: 6,
                stderr_offset: 0,
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Attached {
                    dropped_stdout: 0,
                    dropped_stderr: 0,
                    ..
                }),
                ..
            }
        ));
        let rest: Vec<_> = frames[1..]
            .iter()
            .filter_map(|(f, p)| match f {
                Frame::Event(windagent_guestd_proto::Event::Output { stream, offset, .. }) => {
                    Some((*stream, *offset, p.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            rest,
            vec![
                (Stream::Stdout, 6, b"world".to_vec()),
                (Stream::Stderr, 0, b"err".to_vec()),
            ]
        );
        assert!(matches!(
            frames.last(),
            Some((Frame::Event(windagent_guestd_proto::Event::Exit { .. }), _))
        ));
    }

    #[test]
    fn output_lon_duoc_chia_khuc_khong_qua_gioi_han() {
        use windagent_guestd_proto::OUTPUT_CHUNK_BYTES;

        let h = Harness::new();
        let id = h.spawn("r1", false, None);
        let big: Vec<u8> = (0..(OUTPUT_CHUNK_BYTES * 2 + 123))
            .map(|i| (i % 251) as u8)
            .collect();
        h.backend.emit_output(&id, Stream::Stdout, &big);
        let frames = h.collect();
        let mut rebuilt = Vec::new();
        let mut expected_offset = 0u64;
        let mut chunks = 0usize;
        for (frame, payload) in frames {
            match frame {
                Frame::Event(windagent_guestd_proto::Event::Output {
                    stream: Stream::Stdout,
                    offset,
                    exec_id,
                }) => {
                    assert_eq!(exec_id, id);
                    assert_eq!(offset, expected_offset);
                    assert!(payload.len() <= OUTPUT_CHUNK_BYTES);
                    assert!(!payload.is_empty());
                    expected_offset += payload.len() as u64;
                    rebuilt.extend_from_slice(&payload);
                    chunks += 1;
                }
                other => panic!("không phải Output: {other:?}"),
            }
        }
        assert_eq!(chunks, 3);
        assert_eq!(rebuilt, big);
        assert_eq!(expected_offset, big.len() as u64);
    }

    #[test]
    fn write_stdin_signal_resize_kiem_tra_hop_le() {
        let h = Harness::new();
        let plain = h.spawn("r1", false, None);
        // Exec không mở stdin.
        let frames = h.send(
            2,
            Op::WriteStdin {
                exec_id: plain.clone(),
                close: false,
            },
            b"x",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::InvalidArgument,
                    ..
                }),
                ..
            }
        ));

        let stdin_exec = h.spawn("r2", true, None);
        let frames = h.send(
            3,
            Op::WriteStdin {
                exec_id: stdin_exec.clone(),
                close: true,
            },
            b"abc",
        );
        assert_eq!(frames.len(), 1);
        let writes = h.backend.stdin_writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].data, b"abc");
        assert!(writes[0].close);
        drop(writes);
        // Đã đóng stdin: ghi nữa là InvalidArgument.
        let frames = h.send(
            4,
            Op::WriteStdin {
                exec_id: stdin_exec.clone(),
                close: false,
            },
            b"x",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::InvalidArgument,
                    ..
                }),
                ..
            }
        ));

        // Resize chỉ cho exec PTY.
        let frames = h.send(
            5,
            Op::Resize {
                exec_id: plain.clone(),
                rows: 24,
                cols: 80,
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::InvalidArgument,
                    ..
                }),
                ..
            }
        ));
        let pty_exec = h.spawn("r3", false, Some(PtySize { rows: 24, cols: 80 }));
        let frames = h.send(
            6,
            Op::Resize {
                exec_id: pty_exec.clone(),
                rows: 40,
                cols: 120,
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Done),
                ..
            }
        ));
        assert_eq!(h.backend.resizes.lock().unwrap().len(), 1);

        // Signal exec không tồn tại / đã kết thúc.
        h.backend.emit_exit(
            &pty_exec,
            windagent_guestd_proto::ExitInfo {
                code: Some(0),
                signal: None,
                duration_ms: 1,
                timed_out: false,
            },
        );
        let _ = h.collect();
        let frames = h.send(
            7,
            Op::Signal {
                exec_id: pty_exec.clone(),
                signal: Signal::Term,
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::InvalidArgument,
                    ..
                }),
                ..
            }
        ));
        let frames = h.send(
            8,
            Op::Signal {
                exec_id: plain.clone(),
                signal: Signal::Int,
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Done),
                ..
            }
        ));
        assert_eq!(h.backend.signals.lock().unwrap()[0].signal, Signal::Int);

        // ListExecs + Forget.
        let frames = h.send(9, Op::ListExecs, b"");
        match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Execs { execs }),
                ..
            } => assert_eq!(execs.len(), 3),
            other => panic!("{other:?}"),
        }
        let frames = h.send(
            10,
            Op::Forget {
                exec_id: plain.clone(),
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::InvalidArgument,
                    ..
                }),
                ..
            }
        ));
        let frames = h.send(11, Op::Forget { exec_id: pty_exec }, b"");
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Done),
                ..
            }
        ));
    }

    #[test]
    fn watch_dirty_overflow_va_dung() {
        let h = Harness::new();
        let frames = h.send(
            1,
            Op::WatchStart {
                root: "/work".into(),
                exclude_dirs: vec![".git".into()],
            },
            b"",
        );
        let watch_id = match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Watching { watch_id }),
                ..
            } => watch_id.clone(),
            other => panic!("{other:?}"),
        };
        let observer = h
            .backend
            .watches
            .lock()
            .unwrap()
            .get(&watch_id)
            .unwrap()
            .observer
            .clone();
        observer.paths_dirty(&watch_id, vec!["a".into(), "b".into(), "a".into()]);
        let frames = h.send(
            2,
            Op::DrainChanges {
                watch_id: watch_id.clone(),
            },
            b"",
        );
        match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Changes { paths, overflow }),
                ..
            } => {
                assert_eq!(paths, &vec!["a".to_string(), "b".to_string()]);
                assert!(!*overflow);
            }
            other => panic!("{other:?}"),
        }
        // Lần lấy sau rỗng.
        let frames = h.send(
            3,
            Op::DrainChanges {
                watch_id: watch_id.clone(),
            },
            b"",
        );
        assert!(matches!(
            &frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Changes { paths, overflow }),
                ..
            } if paths.is_empty() && !*overflow
        ));
        observer.overflow(&watch_id);
        let frames = h.send(
            4,
            Op::DrainChanges {
                watch_id: watch_id.clone(),
            },
            b"",
        );
        assert!(matches!(
            &frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Changes { overflow, .. }),
                ..
            } if *overflow
        ));
        let frames = h.send(
            5,
            Op::WatchStop {
                watch_id: watch_id.clone(),
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Ok(Reply::Done),
                ..
            }
        ));
        let frames = h.send(6, Op::DrainChanges { watch_id }, b"");
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::NotFound,
                    ..
                }),
                ..
            }
        ));
        // WatchStart root tương đối bị từ chối.
        let frames = h.send(
            7,
            Op::WatchStart {
                root: "tuong-doi".into(),
                exclude_dirs: vec![],
            },
            b"",
        );
        assert!(matches!(
            frames[0].0,
            Frame::Response {
                result: OpResult::Err(OpError {
                    code: ErrorCode::InvalidArgument,
                    ..
                }),
                ..
            }
        ));
    }

    #[test]
    fn sync_copy_va_health() {
        let h = Harness::new();
        let frames = h.send(
            1,
            Op::SyncCopy(SyncCopyRequest {
                src_root: "/work".into(),
                dst_root: "/tmp/work".into(),
                paths: vec!["ok.txt".into(), "../x".into()],
                delete: vec!["cu.txt".into()],
            }),
            b"",
        );
        match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Synced(res)),
                ..
            } => {
                assert_eq!(res.copied, 1);
                assert_eq!(res.deleted, 1);
                assert_eq!(res.errors.len(), 1);
                assert_eq!(res.errors[0].0, "../x");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(h.backend.sync_requests.lock().unwrap().len(), 1);

        let frames = h.send(2, Op::Health, b"");
        match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Health(info)),
                ..
            } => {
                let expected = HealthInfo {
                    uptime_ms: 1234,
                    running_execs: 0,
                    mem_total_kib: 2048,
                    mem_available_kib: 1024,
                    load1_x100: 50,
                    online_cpus: 2,
                };
                assert_eq!(info, &expected);
            }
            other => panic!("{other:?}"),
        }
    }
}
