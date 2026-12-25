use super::*;
use crate::service::exec_output::TAIL_BYTES;

#[test]
fn output_chunks_never_break_a_character() {
    let bytes = "Đã xong ✅".as_bytes();
    for cut in 0..=bytes.len() {
        let mut pending = bytes[..cut].to_vec();
        let mut text = take_text(&mut pending);
        pending.extend_from_slice(&bytes[cut..]);
        text.push_str(&take_text(&mut pending));
        assert_eq!(text, "Đã xong ✅", "cut at {cut}");
        assert!(pending.is_empty());
    }
    // Bytes that are no text at all are shown at once, except a possible start.
    let mut pending = vec![b'a', 0xff, b'b', 0xc4];
    assert_eq!(take_text(&mut pending), "a\u{fffd}b");
    assert_eq!(pending, [0xc4]);
}

#[tokio::test]
async fn exec_registry_dang_ky_danh_sach_va_go_dung_chu() {
    let service = test_service("reg-list");
    let (id_a, _rx_a, guard_a) = register_fake(&service, "s1", "s1", "sleep 2", 100);
    let (id_b, _rx_b, _guard_b) = register_fake(&service, "s1", "sub-1", "sleep 1", 50);
    let (_id_c, _rx_c, _guard_c) = register_fake(&service, "s2", "s2", "echo c", 10);
    assert_ne!(id_a, id_b, "exec_id phải duy nhất");
    let listed = service.list_execs("s1");
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(listed[0].exec_id, id_b, "cũ trước (started_ms nhỏ hơn)");
    assert_eq!(listed[0].session_id, SessionId::from("sub-1"));
    assert_eq!(listed[0].tool_call_id, Some(ToolCallId::from("call-1")));
    assert_eq!(listed[0].cwd_guest, "/tmp/work");
    assert!(listed.iter().all(|entry| entry.stdin_open));
    assert_eq!(service.list_execs("s2").len(), 1);
    drop(guard_a);
    let listed = service.list_execs("s1");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].exec_id, id_b);
}

#[test]
fn exec_registry_go_dang_ky_khi_panic() {
    let service = test_service("reg-panic");
    let registry = service.exec_registry.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _entry = registry.register(NewExec {
            owner_session_id: "p1".to_string(),
            session_id: SessionId::from("p1"),
            tool_call_id: None,
            command: "sleep 100".to_string(),
            cwd_guest: "/tmp/work".to_string(),
            started_ms: 1,
            guestd: false,
        });
        panic!("exec loop panics");
    }));
    assert!(result.is_err());
    assert!(
        service.list_execs("p1").is_empty(),
        "guard RAII phải gỡ đăng ký khi panic"
    );
}

#[tokio::test]
async fn exec_cancel_dinh_tuyen_dung_exec_va_bao_not_found() {
    let service = test_service("cancel");
    let (id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
    let (id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
    let (id_other, _rxo, _go) = register_fake(&service, "s2", "s2", "cmd3", 3);

    let responder = tokio::spawn(async move {
        match rx2.recv().await {
            Some(ExecRequest::Cancel { reply }) => {
                let _ = reply.send(true);
            }
            _ => panic!("expected cancel on exec2"),
        }
    });
    assert_eq!(service.cancel_exec("s1", &id2).await, Ok(true));
    responder.await.expect("responder");
    assert!(rx1.try_recv().is_err(), "exec1 không được nhận lệnh hủy");

    // Sai VM / không tồn tại -> NotFound.
    assert_eq!(
        service.cancel_exec("s2", &id1).await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        service.cancel_exec("s1", &id_other).await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        service.cancel_exec("s1", "missing-exec").await,
        Err(ErrorCode::NotFound)
    );

    // Exec đã chết (kênh đóng) -> cancelled:false.
    let (id_dead, rx_dead, _gdead) = register_fake(&service, "s1", "s1", "dead", 4);
    drop(rx_dead);
    assert_eq!(service.cancel_exec("s1", &id_dead).await, Ok(false));

    // Vòng exec đóng phản hồi giữa chừng -> cancelled:false.
    let (id_closed, mut rx_closed, _gclosed) = register_fake(&service, "s1", "s1", "closed", 5);
    let closer = tokio::spawn(async move {
        match rx_closed.recv().await {
            Some(ExecRequest::Cancel { reply }) => drop(reply),
            _ => panic!("expected cancel"),
        }
    });
    assert_eq!(service.cancel_exec("s1", &id_closed).await, Ok(false));
    closer.await.expect("closer");

    // Exec đã kết thúc và đã gỡ khỏi sổ: id hợp lệ -> cancelled:false,
    // nhưng hỏi từ VM khác vẫn NotFound.
    let (id_ended, rx_ended, guard_ended) = register_fake(&service, "s1", "s1", "ended", 6);
    drop(rx_ended);
    drop(guard_ended);
    assert_eq!(service.cancel_exec("s1", &id_ended).await, Ok(false));
    assert_eq!(
        service.cancel_exec("s2", &id_ended).await,
        Err(ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn exec_stdin_dinh_tuyen_va_cap_nhat_stdin_open() {
    let service = test_service("stdin");
    let (id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
    let (id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
    let responder = tokio::spawn(async move {
        match rx2.recv().await {
            Some(ExecRequest::Stdin {
                data, close, reply, ..
            }) => {
                assert_eq!(data, b"hello\n");
                assert!(close);
                let _ = reply.send(Ok((data.len(), false)));
            }
            _ => panic!("expected stdin on exec2"),
        }
    });
    assert_eq!(
        service
            .exec_stdin("s1", &id2, "hello\n".to_string(), true)
            .await,
        Ok((6, false))
    );
    responder.await.expect("responder");
    assert!(rx1.try_recv().is_err(), "exec1 không được nhận stdin");
    let listed = service.list_execs("s1");
    let entry1 = listed
        .iter()
        .find(|entry| entry.exec_id == id1)
        .expect("exec1");
    let entry2 = listed
        .iter()
        .find(|entry| entry.exec_id == id2)
        .expect("exec2");
    assert!(entry1.stdin_open, "stdin exec1 còn mở");
    assert!(!entry2.stdin_open, "stdin exec2 đã đóng");

    assert_eq!(
        service.exec_stdin("s2", &id1, "x".to_string(), false).await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        service
            .exec_stdin("s1", "missing-exec", "x".to_string(), false)
            .await,
        Err(ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn gioi_han_ghi_stdin_va_terminal_toi_da_64_kib() {
    let service = test_service("input-limit");
    let big = vec![b'x'; MAX_GUESTD_INPUT_BYTES + 1];
    let error = service
        .terminal_write("s1", "missing", &big)
        .await
        .expect_err("terminal_write quá 64 KiB phải lỗi");
    assert_eq!(error.code, ErrorCode::InvalidParams);
    assert!(
        error.message.contains(&MAX_GUESTD_INPUT_BYTES.to_string()),
        "thông điệp phải nêu giới hạn: {}",
        error.message
    );
    let at_limit = vec![b'x'; MAX_GUESTD_INPUT_BYTES];
    assert_eq!(
        service
            .terminal_write("s1", "missing", &at_limit)
            .await
            .expect_err("đúng giới hạn thì đi tiếp tới bước tìm terminal")
            .code,
        ErrorCode::NotFound
    );

    let big_stdin = "x".repeat(MAX_GUESTD_INPUT_BYTES + 1);
    assert_eq!(
        service
            .exec_stdin("s1", "missing-exec", big_stdin, false)
            .await,
        Err(ErrorCode::InvalidParams)
    );
    let at_limit_stdin = "x".repeat(MAX_GUESTD_INPUT_BYTES);
    assert_eq!(
        service
            .exec_stdin("s1", "missing-exec", at_limit_stdin, false)
            .await,
        Err(ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn guestd_script_sinh_request_id_moi_va_giu_tag_sync() {
    let service = Arc::new(test_service("guestd-sync-reqid"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (ids_tx, ids_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let mut ids = Vec::new();
        for index in 0..2 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(request) = op else {
                panic!("mong đợi Spawn, nhận {op:?}");
            };
            assert_eq!(request.tag.as_deref(), Some("sync"));
            ids.push(request.request_id.clone());
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: format!("sync-{index}"),
                    pid: 30 + index,
                    existing: false,
                },
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: format!("sync-{index}"),
                    exit: exit_info(Some(0), None),
                }),
                &[],
            )
            .await;
        }
        let _ = ids_tx.send(ids);
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    service
        .run_guestd_script(sid, "echo a", Duration::from_secs(5))
        .await
        .expect("script 1");
    service
        .run_guestd_script(sid, "echo b", Duration::from_secs(5))
        .await
        .expect("script 2");
    let ids = ids_rx.await.expect("ids");
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1], "request_id mỗi lần spawn phải khác nhau");
    for id in &ids {
        assert!(uuid::Uuid::parse_str(id).is_ok(), "{id}");
    }
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

#[tokio::test]
async fn dich_vu_dinh_tuyen_qua_exec_moi_nhat_khi_co_lenh_dang_chay() {
    use windagent_vm::ServiceState;
    let service = test_service("service-exec");
    let lock = service.vm_lock("s1").await;
    let guard = lock.lock().await;
    let (_id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
    let (_id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
    let responder = tokio::spawn(async move {
        match rx2.recv().await {
            Some(ExecRequest::Service {
                request: ServiceRequest::Start(spec),
                deadline,
                reply,
            }) => {
                assert_eq!(spec.name, "display");
                assert_eq!(spec.command, "echo hi");
                assert_eq!(
                    spec.env,
                    vec![("WINDAGENT_DISPLAY_TOKEN".to_string(), "tok-abc".to_string())]
                );
                assert!(deadline > Instant::now());
                let _ = reply.send(Ok(ServiceReply::State(ServiceState {
                    name: spec.name,
                    running: true,
                    pid: Some(42),
                    exit_code: None,
                    signal: None,
                })));
            }
            _ => panic!("expected service start on latest exec"),
        }
        match rx2.recv().await {
            Some(ExecRequest::Service {
                request: ServiceRequest::Stop { name, grace },
                reply,
                ..
            }) => {
                assert_eq!(name, "display");
                assert_eq!(grace, Duration::from_secs(5));
                let _ = reply.send(Ok(ServiceReply::State(ServiceState {
                    name,
                    running: false,
                    pid: None,
                    exit_code: None,
                    signal: Some(15),
                })));
            }
            _ => panic!("expected service stop on latest exec"),
        }
    });
    service
        .start_service_with_env(
            "s1",
            "display",
            "echo hi",
            &[("WINDAGENT_DISPLAY_TOKEN".to_string(), "tok-abc".to_string())],
        )
        .await
        .expect("start service via exec");
    service
        .stop_service("s1", "display")
        .await
        .expect("stop service via exec");
    responder.await.expect("responder");
    assert!(
        rx1.try_recv().is_err(),
        "exec cũ không được nhận yêu cầu dịch vụ"
    );
    drop(guard);
}

#[tokio::test]
async fn dich_vu_khi_vm_ranh_khong_gui_qua_exec_registry() {
    let service = test_service("service-idle");
    let (_id, mut rx, _g) = register_fake(&service, "s1", "s1", "idle-cmd", 1);
    let error = service
        .start_service("s1", "display", "echo hi")
        .await
        .expect_err("phiên chưa có VM");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        rx.try_recv().is_err(),
        "đường rảnh không được gửi yêu cầu dịch vụ qua control exec"
    );
}

#[test]
fn live_tail_chen_output_theo_thu_tu_va_gio_hoa_nhip() {
    let start = Instant::now();
    let mut tail = LiveTail::new(start);
    tail.push(b"out-1\n");
    tail.push(b"err-1\n");
    tail.push(b"out-2\n");
    assert!(
        tail.tick(start + Duration::from_millis(100)).is_none(),
        "chưa tới nhịp 250 ms"
    );
    let preview = tail
        .tick(start + PROGRESS_INTERVAL)
        .expect("phát preview đúng nhịp");
    assert_eq!(preview.tail, "out-1\nerr-1\nout-2\n");
    assert_eq!(preview.total_bytes, 18);
    assert!(
        tail.tick(start + PROGRESS_INTERVAL + Duration::from_millis(100))
            .is_none(),
        "không phát dày hơn 250 ms"
    );
    let later = tail.tick(start + PROGRESS_INTERVAL * 2).expect("chu kỳ kế");
    assert_eq!(later.total_bytes, 18);
}

#[test]
fn live_tail_giu_dung_kich_thuoc_tail_bytes() {
    let start = Instant::now();
    let mut tail = LiveTail::new(start);
    let big = vec![b'a'; TAIL_BYTES + 100];
    tail.push(&big);
    let preview = tail.tick(start + PROGRESS_INTERVAL).expect("preview");
    assert_eq!(preview.tail.len(), TAIL_BYTES);
    assert_eq!(preview.total_bytes, (TAIL_BYTES + 100) as u64);
}

#[tokio::test]
async fn guestd_exec_detached_hien_trong_list_doc_output_va_forget() {
    let service = Arc::new(test_service("guestd-detached"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let records = vec![
        sample_record(
            "e-running",
            "old-run",
            Some("call-old-run"),
            "sleep 30",
            100,
            ExecState::Running,
            5,
            2,
        ),
        sample_record(
            "e-exited",
            "old-done",
            Some("call-old-done"),
            "echo hi",
            200,
            ExecState::Exited(exit_info(Some(0), None)),
            3,
            0,
        ),
        sample_record(
            "e-term",
            "old-term",
            Some(TERMINAL_TAG),
            "bash",
            300,
            ExecState::Running,
            0,
            0,
        ),
        sample_record(
            "e-sync",
            "old-sync",
            Some("sync"),
            "rsync",
            400,
            ExecState::Exited(exit_info(Some(0), None)),
            0,
            0,
        ),
    ];
    let guest_records = records.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        for _ in 0..6 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::ListExecs => {
                    wire.reply_ok(
                        id,
                        Reply::Execs {
                            execs: guest_records.clone(),
                        },
                    )
                    .await;
                }
                Op::Attach {
                    exec_id,
                    stdout_offset,
                    stderr_offset,
                } => {
                    assert_eq!(exec_id, "e-exited");
                    assert_eq!((stdout_offset, stderr_offset), (1, 0));
                    wire.reply_ok(
                        id,
                        Reply::Attached {
                            state: ExecState::Exited(exit_info(Some(0), None)),
                            dropped_stdout: 0,
                            dropped_stderr: 0,
                        },
                    )
                    .await;
                    wire.send(
                        Frame::Event(Event::Output {
                            exec_id: "e-exited".into(),
                            stream: Stream::Stdout,
                            offset: 1,
                        }),
                        b"i\n",
                    )
                    .await;
                    wire.send(
                        Frame::Event(Event::Exit {
                            exec_id: "e-exited".into(),
                            exit: exit_info(Some(0), None),
                        }),
                        &[],
                    )
                    .await;
                }
                Op::Forget { exec_id } => {
                    assert_eq!(exec_id, "e-exited");
                    wire.reply_ok(id, Reply::Done).await;
                }
                other => panic!("op bất ngờ: {other:?}"),
            }
        }
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");

    let listed = service.list_execs_all(sid).await;
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert!(listed.iter().all(|entry| entry.detached));
    assert!(!listed.iter().any(|entry| entry.exec_id == "e-term"));
    assert!(!listed.iter().any(|entry| entry.exec_id == "e-sync"));
    let running = listed
        .iter()
        .find(|entry| entry.exec_id == "e-running")
        .expect("e-running");
    assert_eq!(running.state, VmExecState::Running);
    assert_eq!(running.exit_code, None);
    assert!(running.stdin_open);
    let exited = listed
        .iter()
        .find(|entry| entry.exec_id == "e-exited")
        .expect("e-exited");
    assert_eq!(exited.state, VmExecState::Exited);
    assert_eq!(exited.exit_code, Some(0));
    assert!(!exited.stdin_open);

    let output = service
        .exec_output(sid, "e-exited", 2)
        .await
        .expect("exec_output");
    assert_eq!(output.text, "i\n");
    assert!(output.truncated, "3 byte > max_bytes 2");
    assert_eq!(output.state, VmExecState::Exited);
    assert_eq!(output.exit_code, Some(0));

    let error = service
        .exec_forget(sid, "e-running")
        .await
        .expect_err("lệnh đang chạy không được bỏ");
    assert_eq!(
        error.code,
        ErrorCode::LifecycleConflict,
        "{}",
        error.message
    );
    assert!(service.exec_forget(sid, "e-exited").await.expect("forget"));
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

#[tokio::test]
async fn guestd_huy_exec_detached_gui_signal_term_roi_kill() {
    let service = Arc::new(test_service("guestd-detached-cancel"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let record = sample_record(
            "e-detached",
            "old-1",
            Some("call-old"),
            "sleep 30",
            100,
            ExecState::Running,
            0,
            0,
        );
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::ListExecs), "{op:?}");
        wire.reply_ok(
            id,
            Reply::Execs {
                execs: vec![record],
            },
        )
        .await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(
            matches!(
                op,
                Op::Signal {
                    signal: Signal::Term,
                    ..
                }
            ),
            "{op:?}"
        );
        wire.reply_ok(id, Reply::Done).await;
        let (id, op, _) = wire.expect_request(Duration::from_secs(4)).await;
        assert!(
            matches!(
                op,
                Op::Signal {
                    signal: Signal::Kill,
                    ..
                }
            ),
            "{op:?}"
        );
        wire.reply_ok(id, Reply::Done).await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    assert!(
        service
            .cancel_exec(sid, "e-detached")
            .await
            .expect("cancel")
    );
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

/// Giao diện mở output của lệnh đang chạy: lệnh đó luôn có handle của lượt
/// chạy theo dõi, nên phải đọc phần cuối host đang giữ thay vì gắn lần nữa.
#[tokio::test]
async fn exec_output_doc_duoc_lenh_dang_co_nguoi_theo_doi() {
    let service = Arc::new(test_service("guestd-output-followed"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let (port, token) = (binding.port, binding.token.clone());
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let record = sample_record("e-run", "r-1", None, "sleep 9", 1, ExecState::Running, 9, 0);
        for _ in 0..2 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Attach { .. } => {
                    let state = ExecState::Running;
                    wire.reply_ok(
                        id,
                        Reply::Attached {
                            state,
                            dropped_stdout: 0,
                            dropped_stderr: 0,
                        },
                    )
                    .await;
                    wire.send(
                        Frame::Event(Event::Output {
                            exec_id: "e-run".into(),
                            stream: Stream::Stdout,
                            offset: 0,
                        }),
                        b"dang chay",
                    )
                    .await;
                }
                Op::ListExecs => {
                    let execs = vec![record.clone()];
                    wire.reply_ok(id, Reply::Execs { execs }).await;
                }
                other => panic!("op bất ngờ: {other:?}"),
            }
        }
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    let mut follower = service.guestd.attach(sid, "e-run").await.expect("attach");
    assert!(matches!(
        follower.next_event().await,
        Some(ExecEvent::Output { .. })
    ));

    let output = service.exec_output(sid, "e-run", 64).await.expect("output");
    assert_eq!(output.text, "dang chay");
    assert!(!output.truncated);
    assert_eq!(output.state, VmExecState::Running);
    let short = service.guestd.tail(sid, "e-run", 4).expect("tail");
    assert_eq!(short, b"chay");
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}
