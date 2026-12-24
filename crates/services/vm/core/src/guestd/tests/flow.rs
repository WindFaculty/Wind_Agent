use super::*;

#[tokio::test]
async fn ket_noi_thu_hai_hop_le_thay_ket_noi_thu_nhat() {
    let hub = GuestdHub::new();
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let mut guest1 = handshake_ok(port, "s1", &token, "boot-1", 0).await;
    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");

    let token2 = token.clone();
    let guest2 = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token2, "boot-1", 1).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Health), "mong đợi Health, nhận {op:?}");
        wire.reply_ok(id, Reply::Health(sample_health())).await;
    });
    assert!(
        guest1.expect_closed(WAIT).await,
        "kết nối cũ phải bị đóng khi có kết nối mới hợp lệ"
    );
    assert_eq!(
        hub.health("s1").await.expect("gọi qua guest 2"),
        sample_health()
    );
    guest2.await.expect("guest 2 không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn unregister_bao_lost_va_dong_cong() {
    let hub = GuestdHub::new();
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        let Op::Spawn(_) = op else {
            panic!("mong đợi Spawn");
        };
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 9,
                existing: false,
            },
        )
        .await;
        let _ = wire.recv(Duration::from_secs(3)).await;
    });
    let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
    hub.unregister_session("s1").await;
    match next_event(&mut handle).await {
        ExecEvent::Lost { reason } => assert!(!reason.is_empty()),
        other => panic!("mong đợi Lost sau unregister, nhận {other:?}"),
    }
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err(),
        "cổng phiên không còn nghe sau unregister"
    );
    guest.await.expect("guest giả không panic");
}

#[tokio::test]
async fn attach_not_found_tra_lost() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let token1 = token.clone();
    let guest1 = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token1, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        let Op::Spawn(_) = op else {
            panic!("mong đợi Spawn");
        };
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 7,
                existing: false,
            },
        )
        .await;
    });
    let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
    guest1.await.expect("guest 1 không panic");

    let guest2 = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 1).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(
            matches!(op, Op::Attach { .. }),
            "mong đợi Attach, nhận {op:?}"
        );
        wire.reply_err(
            id,
            OpError {
                code: ErrorCode::NotFound,
                message: "exec đã bị quên".into(),
            },
        )
        .await;
    });
    match next_event(&mut handle).await {
        ExecEvent::Lost { reason } => {
            assert!(reason.contains("không còn"), "lý do Lost: {reason}");
        }
        other => panic!("mong đợi Lost, nhận {other:?}"),
    }
    guest2.await.expect("guest 2 không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn bind_session_with_dung_cong_token_va_tu_choi_token_hong() {
    let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("cổng tạm");
    let port = probe.local_addr().expect("addr").port();
    drop(probe);
    let token = "ab".repeat(32);
    let hub = GuestdHub::new();
    let binding = hub
        .bind_session_with("s1", port, token.clone())
        .await
        .expect("bind với token cho trước");
    assert_eq!(binding.port, port);
    assert_eq!(binding.token, token);
    assert_eq!(hub.binding("s1"), Some(binding.clone()));
    assert_eq!(
        hub.bind_session_with("s1", 1, "cd".repeat(32))
            .await
            .expect("phiên đã bind giữ nguyên"),
        binding
    );
    assert_eq!(hub.binding("s2"), None);

    let error = hub
        .bind_session_with("s2", port + 1, "khong-phai-token".to_string())
        .await
        .expect_err("token sai dạng phải lỗi");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    let error = hub
        .bind_session_with("s2", 0, token.clone())
        .await
        .expect_err("cổng 0 phải lỗi");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

    // Token cũ được chấp nhận; token khác bị từ chối.
    let _guest = handshake_ok(port, "s1", &token, "boot-1", 0).await;
    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
    let other_port = {
        let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("cổng tạm 2");
        let value = probe.local_addr().expect("addr").port();
        drop(probe);
        value
    };
    let other = hub
        .bind_session_with("s3", other_port, "cd".repeat(32))
        .await
        .expect("bind phiên khác");
    let mut wrong = Wire::connect(other.port).await;
    wrong
        .send(
            Frame::Hello(make_hello("s3", &token, "boot-1", 0, "0.1")),
            &[],
        )
        .await;
    expect_rejected_and_closed(&mut wrong).await;
    handshake_ok(other.port, "s3", &other.token, "boot-1", 0).await;
    hub.unregister_session("s1").await;
    hub.unregister_session("s3").await;
}

#[tokio::test]
async fn attach_from_gui_offset_chi_dinh() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Attach {
                exec_id,
                stdout_offset,
                stderr_offset,
            } => {
                assert_eq!(exec_id, "e9");
                assert_eq!((stdout_offset, stderr_offset), (5, 2));
            }
            other => panic!("mong đợi Attach, nhận {other:?}"),
        }
        wire.reply_ok(
            id,
            Reply::Attached {
                state: ExecState::Running,
                dropped_stdout: 0,
                dropped_stderr: 0,
            },
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e9".into(),
                stream: Stream::Stdout,
                offset: 5,
            }),
            b"x",
        )
        .await;
    });
    let mut handle = hub
        .attach_from("s1", "e9", 5, 2)
        .await
        .expect("attach_from");
    assert_eq!(handle.exec_id, "e9");
    assert_eq!(
        next_event(&mut handle).await,
        ExecEvent::Output {
            stream: Stream::Stdout,
            offset: 5,
            data: b"x".to_vec(),
        }
    );
    guest.await.expect("guest không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn spawn_moi_ma_guest_tra_existing_bi_coi_la_loi_giao_thuc() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e-cu".into(),
                pid: 3,
                existing: true,
            },
        )
        .await;
        let _ = wire.recv(Duration::from_millis(200)).await;
    });
    hub.wait_connected("s1", WAIT).await.expect("connected");
    let error = hub
        .spawn("s1", spawn_req("id-moi"))
        .await
        .err()
        .expect("existing=true cho spawn mới phải lỗi");
    assert!(matches!(error, GuestdError::Protocol(_)), "nhận {error:?}");
    assert!(!hub.has_handle("s1", "e-cu"), "không được tạo handle");
    guest.await.expect("guest không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn create_handle_duplicate_tra_loi_va_khong_ghi_de_handle_song() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        for request in 0..2 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e-trung".into(),
                    pid: 10 + request,
                    existing: false,
                },
            )
            .await;
        }
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e-trung".into(),
                stream: Stream::Stdout,
                offset: 0,
            }),
            b"ok",
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e-trung".into(),
                exit: exit_code(0),
            }),
            &[],
        )
        .await;
    });
    hub.wait_connected("s1", WAIT).await.expect("connected");
    let mut first = hub.spawn("s1", spawn_req("r1")).await.expect("spawn 1");
    let error = hub
        .spawn("s1", spawn_req("r2"))
        .await
        .err()
        .expect("trùng exec_id sống phải lỗi");
    assert!(matches!(error, GuestdError::Protocol(_)), "nhận {error:?}");
    let (outs, exit) = collect_until_exit(&mut first).await;
    assert_eq!(outs, vec![(Stream::Stdout, 0, b"ok".to_vec())]);
    // Người theo dõi đã lấy hết output mà người khác vẫn đọc được phần cuối.
    assert_eq!(hub.tail("s1", "e-trung", 64), Some(b"ok".to_vec()));
    assert_eq!(hub.tail("s1", "e-trung", 1), Some(b"k".to_vec()));
    assert_eq!(hub.tail("s1", "e-khac", 64), None);
    assert_eq!(exit.code, Some(0));
    guest.await.expect("guest không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn timeout_ngoai_go_pending_khoi_conn() {
    let hub = GuestdHub::with_timeouts(Duration::from_secs(5), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Health), "mong đợi Health: {op:?}");
        // Không trả lời request đầu để future bị timeout bên ngoài hủy.
        let (id2, op2, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op2, Op::Health), "mong đợi Health 2: {op2:?}");
        wire.reply_ok(id2, Reply::Health(sample_health())).await;
        let _ = id;
    });
    hub.wait_connected("s1", WAIT).await.expect("connected");
    let timed = tokio::time::timeout(Duration::from_millis(50), hub.health("s1")).await;
    assert!(timed.is_err(), "request đầu phải bị timeout ngoài hủy");
    let session = hub.session_opt("s1").expect("session");
    let conn = session.active_conn().expect("còn kết nối");
    assert_eq!(
        conn.pending_lock().len(),
        0,
        "future bị hủy phải gỡ mục pending"
    );
    assert_eq!(
        hub.health("s1").await.expect("request sau"),
        sample_health()
    );
    guest.await.expect("guest không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn event_output_qua_gioi_han_chunk_dong_ket_noi() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
    hub.wait_connected("s1", WAIT).await.expect("connected");
    let too_big = vec![b'x'; windagent_guestd_proto::OUTPUT_CHUNK_BYTES + 1];
    wire.send(
        Frame::Event(Event::Output {
            exec_id: "e1".into(),
            stream: Stream::Stdout,
            offset: 0,
        }),
        &too_big,
    )
    .await;
    assert!(
        wire.expect_closed(WAIT).await,
        "guest gửi Output quá chunk phải bị đóng kết nối"
    );
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn hang_doi_output_qua_gioi_han_bi_cat_nhung_exit_van_toi() {
    let hub = GuestdHub::with_timeouts(Duration::from_secs(5), Duration::from_millis(500));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (sent_tx, sent_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 8,
                existing: false,
            },
        )
        .await;
        let chunk = vec![b'a'; windagent_guestd_proto::OUTPUT_CHUNK_BYTES];
        for index in 0..130u64 {
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e1".into(),
                    stream: Stream::Stdout,
                    offset: index * windagent_guestd_proto::OUTPUT_CHUNK_BYTES as u64,
                }),
                &chunk,
            )
            .await;
        }
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e1".into(),
                exit: exit_code(0),
            }),
            &[],
        )
        .await;
        let _ = sent_tx.send(());
        let _ = wire.recv(Duration::from_millis(200)).await;
    });
    hub.wait_connected("s1", WAIT).await.expect("connected");
    let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
    sent_rx.await.expect("guest gửi xong");
    let session = hub.session_opt("s1").expect("session");
    let deadline = Instant::now() + WAIT;
    loop {
        let (overflowed, exited) = session
            .lock_state()
            .handles
            .get("e1")
            .map_or((false, false), |entry| (entry.overflowed, entry.exited));
        if overflowed && exited {
            break;
        }
        assert!(Instant::now() < deadline, "host chưa xử lý hết output/exit");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut data_bytes = 0usize;
    let mut saw_marker = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = tokio::time::timeout_at(deadline, handle.next_event())
            .await
            .expect("hết hạn chờ event")
            .expect("còn event");
        match event {
            ExecEvent::Output { data, .. } => {
                let text = String::from_utf8_lossy(&data);
                if text.contains("bị cắt") {
                    saw_marker = true;
                } else {
                    data_bytes += data.len();
                }
            }
            ExecEvent::Exit(exit) => {
                assert_eq!(exit.code, Some(0));
                break;
            }
            ExecEvent::Lost { reason } => panic!("Lost bất ngờ: {reason}"),
        }
    }
    assert!(saw_marker, "phải có marker báo output bị cắt");
    assert!(
        data_bytes <= MAX_HANDLE_PENDING_BYTES as usize,
        "output đang chờ vượt giới hạn: {data_bytes}"
    );
    assert_eq!(
        data_bytes, MAX_HANDLE_PENDING_BYTES as usize,
        "chỉ phần trong giới hạn được giao"
    );
    guest.await.expect("guest không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn buffered_events_bi_gioi_han_byte_va_giu_exit() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let _guest = handshake_ok(binding.port, "s1", &binding.token, "boot-1", 0).await;
    hub.wait_connected("s1", WAIT).await.expect("connected");
    let session = hub.session_opt("s1").expect("session");
    let conn = session.active_conn().expect("conn");
    {
        let mut state = session.lock_state();
        state.pending_handle_ids.insert("e-pending".into());
    }
    let chunk = vec![b'b'; windagent_guestd_proto::OUTPUT_CHUNK_BYTES];
    for index in 0..130u64 {
        handle_event(
            session.as_ref(),
            conn.as_ref(),
            Event::Output {
                exec_id: "e-pending".into(),
                stream: Stream::Stdout,
                offset: index * windagent_guestd_proto::OUTPUT_CHUNK_BYTES as u64,
            },
            chunk.clone(),
        );
    }
    handle_event(
        session.as_ref(),
        conn.as_ref(),
        Event::Exit {
            exec_id: "e-pending".into(),
            exit: exit_code(0),
        },
        Vec::new(),
    );
    {
        let state = session.lock_state();
        let buffered = state
            .buffered_events
            .get("e-pending")
            .expect("có event đệm");
        assert!(buffered.bytes <= MAX_BUFFERED_EVENT_BYTES);
        assert!(buffered.overflowed, "phải đánh dấu tràn");
        assert!(buffered.dropped_bytes > 0);
        assert!(
            buffered
                .events
                .iter()
                .any(|(event, _)| matches!(event, Event::Exit { .. })),
            "Exit phải được giữ lại"
        );
    }
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn noi_lai_sau_host_restart_kill_forget_terminal_khong_so_huu() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 3).await;
        let running_term = ExecRecord {
            exec_id: "e-term".into(),
            request_id: "t1".into(),
            tag: Some("terminal".into()),
            pid: 21,
            command: "bash".into(),
            cwd: "/tmp/work".into(),
            started_ms: 10,
            state: ExecState::Running,
            stdout_len: 0,
            stderr_len: 0,
            pty: true,
            stdin_open: true,
        };
        let exited_term = ExecRecord {
            exec_id: "e-term-xong".into(),
            request_id: "t2".into(),
            tag: Some("terminal".into()),
            state: ExecState::Exited(exit_code(0)),
            ..running_term.clone()
        };
        let other = ExecRecord {
            exec_id: "e-call".into(),
            request_id: "r1".into(),
            tag: Some("call-1".into()),
            state: ExecState::Running,
            ..running_term.clone()
        };
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::ListExecs), "mong đợi ListExecs: {op:?}");
        wire.reply_ok(
            id,
            Reply::Execs {
                execs: vec![other, exited_term, running_term],
            },
        )
        .await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Signal { exec_id, signal } => {
                assert_eq!(exec_id, "e-term");
                assert_eq!(signal, Signal::Kill);
            }
            other => panic!("mong đợi Signal Kill, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Forget { exec_id } => assert_eq!(exec_id, "e-term"),
            other => panic!("mong đợi Forget, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        assert!(
            wire.recv(Duration::from_millis(200)).await.is_none(),
            "không được đụng exec tag khác hay terminal đã kết thúc"
        );
    });
    hub.wait_connected("s1", WAIT).await.expect("connected");
    guest.await.expect("guest không panic");
    hub.unregister_session("s1").await;
}
