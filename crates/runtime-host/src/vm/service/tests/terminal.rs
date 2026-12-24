use super::*;

#[tokio::test]
async fn dong_moi_terminal_cua_moi_phien_khi_host_tat() {
    let service = test_service("close-all-terminals");
    for sid in ["s1", "s2"] {
        service.terminals.lock().expect("terminals").insert(
            sid.to_string(),
            HashMap::from([(
                format!("term-{sid}"),
                TerminalSlot {
                    exec_id: None,
                    buffer: Arc::new(StdMutex::new(TerminalBuffer::new(64))),
                    task: None,
                    shared_vm: None,
                },
            )]),
        );
    }
    service.close_all_terminals_all_sessions().await;
    assert!(
        service.terminals.lock().expect("terminals").is_empty(),
        "mọi terminal của mọi phiên phải được đóng"
    );
}

#[tokio::test]
async fn terminal_loi_khi_khong_co_guestd_va_khong_tim_thay() {
    let service = test_service("terminal-noguestd");
    let error = service
        .terminal_open("s1", 80, 24)
        .await
        .expect_err("chưa có guestd");
    assert_eq!(error.code, ErrorCode::InvalidParams);
    assert!(
        error
            .message
            .contains("Terminal cần daemon guest (phiên root, mạng Default)"),
        "{}",
        error.message
    );
    assert_eq!(
        service
            .terminal_read("s1", "missing", 0)
            .await
            .expect_err("không có terminal")
            .code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn terminal_mo_doc_ghi_resize_dong_va_gioi_han_bon() {
    let service = Arc::new(test_service("terminal-flow"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        let Op::Spawn(request) = op else {
            panic!("mong đợi Spawn, nhận {op:?}");
        };
        assert_eq!(request.cwd, "/tmp/work");
        assert!(
            request.command.contains("/bin/bash -l") && request.command.contains("/bin/sh -l"),
            "{}",
            request.command
        );
        assert_eq!(request.pty, Some(PtySize { rows: 24, cols: 80 }));
        assert!(request.stdin);
        assert_eq!(request.tag.as_deref(), Some(TERMINAL_TAG));
        assert!(request.env.iter().any(|(key, _)| key == "PATH"));
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "term-e1".into(),
                pid: 77,
                existing: false,
            },
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "term-e1".into(),
                stream: Stream::Stdout,
                offset: 0,
            }),
            b"hello\r\n",
        )
        .await;
        let (id, op, payload) = wire.expect_request(WAIT).await;
        match op {
            Op::WriteStdin { exec_id, close } => {
                assert_eq!(exec_id, "term-e1");
                assert!(!close);
                assert_eq!(payload, b"ls\n");
            }
            other => panic!("mong đợi WriteStdin, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Resize {
                exec_id,
                rows,
                cols,
            } => {
                assert_eq!(exec_id, "term-e1");
                assert_eq!((rows, cols), (40, 120));
            }
            other => panic!("mong đợi Resize, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Signal { exec_id, signal } => {
                assert_eq!(exec_id, "term-e1");
                assert_eq!(signal, Signal::Term);
            }
            other => panic!("mong đợi Signal, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    let terminal_id = service.terminal_open(sid, 80, 24).await.expect("open");
    let deadline = Instant::now() + WAIT;
    let chunk = loop {
        let chunk = service
            .terminal_read(sid, &terminal_id, 0)
            .await
            .expect("read");
        if !chunk.data.is_empty() {
            break chunk;
        }
        assert!(Instant::now() < deadline, "chưa nhận output terminal");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(chunk.data, b"hello\r\n");
    assert_eq!(chunk.next_offset, 7);
    assert!(!chunk.exited);
    let empty = service
        .terminal_read(sid, &terminal_id, 7)
        .await
        .expect("read cuối");
    assert!(empty.data.is_empty());
    assert_eq!(empty.next_offset, 7);
    service
        .terminal_write(sid, &terminal_id, b"ls\n")
        .await
        .expect("write");
    service
        .terminal_resize(sid, &terminal_id, 120, 40)
        .await
        .expect("resize");
    service
        .terminal_close(sid, &terminal_id)
        .await
        .expect("close");
    assert_eq!(
        service
            .terminal_read(sid, &terminal_id, 0)
            .await
            .expect_err("đã đóng")
            .code,
        ErrorCode::NotFound
    );
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;

    // Giới hạn tối đa 4 terminal mỗi phiên (terminal thứ 5 bị từ chối
    // trước khi gửi Spawn tới guest).
    let service = Arc::new(test_service("terminal-limit"));
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (release_tx, release_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        for index in 0..4 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "{op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: format!("term-{index}"),
                    pid: 100 + index,
                    existing: false,
                },
            )
            .await;
        }
        let _ = release_rx.await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    for _ in 0..4 {
        service
            .terminal_open(sid, 80, 24)
            .await
            .expect("mở 4 terminal");
    }
    let error = service
        .terminal_open(sid, 80, 24)
        .await
        .expect_err("terminal thứ 5 phải bị từ chối");
    assert!(
        error.message.contains("tối đa 4 terminal"),
        "{}",
        error.message
    );
    let _ = release_tx.send(());
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

#[test]
fn bo_dem_terminal_vong_offset_tuyet_doi_va_kep_offset() {
    let mut buffer = TerminalBuffer::new(8);
    assert_eq!(buffer.total(), 0);
    buffer.push(b"abc");
    assert_eq!(buffer.total(), 3);
    assert_eq!(buffer.read(0, 2), (b"ab".to_vec(), 2));
    assert_eq!(buffer.read(2, 10), (b"c".to_vec(), 3));
    assert_eq!(buffer.read(3, 10), (Vec::new(), 3));
    assert_eq!(buffer.read(99, 10), (Vec::new(), 3));
    buffer.push(b"defgh");
    assert_eq!(buffer.total(), 8);
    assert_eq!(buffer.read(0, 100), (b"abcdefgh".to_vec(), 8));
    buffer.push(b"ijkl");
    // Vòng 8 byte giữ 4 byte cuối: offset tuyệt đối vẫn tăng tới 12.
    assert_eq!(buffer.total(), 12);
    assert_eq!(buffer.read(0, 100), (b"efghijkl".to_vec(), 12));
    assert_eq!(buffer.read(5, 2), (b"fg".to_vec(), 7));
    buffer.mark_exited(Some(0));
    assert!(buffer.exited);
    assert_eq!(buffer.exit_code, Some(0));
}
