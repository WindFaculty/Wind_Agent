use super::*;

#[tokio::test]
async fn bind_cong_co_dinh_giu_nguyen_va_bao_loi_khi_cong_ban() {
    let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("cổng tạm");
    let port = probe.local_addr().expect("addr").port();
    drop(probe);
    let hub = GuestdHub::new();
    let binding = hub
        .bind_session_at("s1", Some(port))
        .await
        .expect("bind cổng cố định");
    assert_eq!(binding.port, port);
    assert_eq!(
        hub.bind_session_at("s1", None).await.expect("bind lại"),
        binding,
        "phiên đã có listener thì giữ nguyên cổng/token cũ"
    );
    let other = GuestdHub::new();
    assert!(
        other.bind_session_at("s2", Some(port)).await.is_err(),
        "cổng đã bị giữ thì bind cố định phải lỗi"
    );
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn bind_va_guest_hop_le_ket_noi() {
    let hub = GuestdHub::new();
    let binding = hub.bind_session("s1").await.expect("bind");
    assert_ne!(binding.port, 0);
    assert_eq!(binding.token.len(), 64);
    assert!(binding.token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(hub.bind_session("s1").await.expect("bind lại"), binding);

    let _guest = handshake_ok(binding.port, "s1", &binding.token, "boot-1", 0).await;
    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
    let status = hub.status("s1");
    assert!(status.connected);
    assert_eq!(status.boot_id.as_deref(), Some("boot-1"));
    assert_eq!(status.guestd_version.as_deref(), Some("0.1.0-test"));
    assert_eq!(status.reconnects, 0);
    assert_eq!(status.capabilities.len(), 5);
    assert!(status.capabilities.contains(&Capability::Exec));
    assert_eq!(hub.status("phiên-khác"), GuestdStatus::default());
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn bat_tay_tu_choi_sai_va_hub_van_nhan_guest_dung() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(120));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();

    // Token sai.
    let mut wire = Wire::connect(port).await;
    wire.send(
        Frame::Hello(make_hello("s1", "deadbeef", "boot-1", 0, "0.1")),
        &[],
    )
    .await;
    expect_rejected_and_closed(&mut wire).await;

    // Session sai.
    let mut wire = Wire::connect(port).await;
    wire.send(
        Frame::Hello(make_hello("s2", &token, "boot-1", 0, "0.1")),
        &[],
    )
    .await;
    expect_rejected_and_closed(&mut wire).await;

    // Sai phiên bản giao thức.
    let mut wrong = make_hello("s1", &token, "boot-1", 0, "0.1");
    wrong.proto_version = PROTO_VERSION + 1;
    let mut wire = Wire::connect(port).await;
    wire.send(Frame::Hello(wrong), &[]).await;
    expect_rejected_and_closed(&mut wire).await;

    // Không gửi Hello trong hạn.
    let mut wire = Wire::connect(port).await;
    expect_rejected_and_closed(&mut wire).await;

    // Khung quá lớn bị đóng không cần HelloAck.
    let mut wire = Wire::connect(port).await;
    let header = ((MAX_HEADER_BYTES as u32) + 1).to_be_bytes();
    wire.stream.write_all(&header).await.expect("ghi header");
    wire.stream
        .write_all(&0u32.to_be_bytes())
        .await
        .expect("ghi payload len");
    wire.stream.flush().await.expect("flush");
    assert!(
        wire.expect_closed(WAIT).await,
        "khung quá lớn phải đóng kết nối"
    );

    // Sau tất cả các lỗi, guest đúng vẫn kết nối được.
    let _guest = handshake_ok(port, "s1", &token, "boot-1", 0).await;
    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn spawn_hai_exec_xen_ke_van_dung_handle() {
    let hub = GuestdHub::new();
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let mut ids = Vec::new();
        for _ in 0..2 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(req) = op else {
                panic!("mong đợi Spawn, nhận {op:?}");
            };
            ids.push(id);
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: format!("e-{}", req.request_id),
                    pid: 100 + id as u32,
                    existing: false,
                },
            )
            .await;
        }
        assert!(ids[1] > ids[0], "id request phải tăng dần theo phiên");
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e-r1".into(),
                stream: Stream::Stdout,
                offset: 0,
            }),
            b"one ",
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e-r2".into(),
                stream: Stream::Stderr,
                offset: 0,
            }),
            b"A",
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e-r1".into(),
                stream: Stream::Stdout,
                offset: 4,
            }),
            b"two",
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e-r2".into(),
                stream: Stream::Stderr,
                offset: 1,
            }),
            b"B",
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e-r1".into(),
                exit: exit_code(0),
            }),
            &[],
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e-r2".into(),
                exit: exit_code(3),
            }),
            &[],
        )
        .await;
    });

    let (h1, h2) = tokio::join!(
        hub.spawn("s1", spawn_req("r1")),
        hub.spawn("s1", spawn_req("r2"))
    );
    let mut h1 = h1.expect("spawn 1");
    let mut h2 = h2.expect("spawn 2");
    assert_eq!(h1.exec_id, "e-r1");
    assert_eq!(h2.exec_id, "e-r2");
    assert!(!h1.existing);
    let (outs1, exit1) = collect_until_exit(&mut h1).await;
    let (outs2, exit2) = collect_until_exit(&mut h2).await;
    assert_eq!(
        outs1,
        vec![
            (Stream::Stdout, 0, b"one ".to_vec()),
            (Stream::Stdout, 4, b"two".to_vec()),
        ]
    );
    assert_eq!(
        outs2,
        vec![
            (Stream::Stderr, 0, b"A".to_vec()),
            (Stream::Stderr, 1, b"B".to_vec()),
        ]
    );
    assert_eq!(exit1.code, Some(0));
    assert_eq!(exit2.code, Some(3));
    guest.await.expect("guest giả không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn noi_lai_cung_boot_id_tu_attach_va_bo_trung() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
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
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e1".into(),
                stream: Stream::Stdout,
                offset: 0,
            }),
            b"abc",
        )
        .await;
    });
    let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
    guest1.await.expect("guest 1 không panic");
    assert_eq!(
        next_event(&mut handle).await,
        ExecEvent::Output {
            stream: Stream::Stdout,
            offset: 0,
            data: b"abc".to_vec(),
        }
    );

    let token2 = token.clone();
    let guest2 = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token2, "boot-1", 1).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Attach {
                exec_id,
                stdout_offset,
                stderr_offset,
            } => {
                assert_eq!(exec_id, "e1");
                assert_eq!(stdout_offset, 3);
                assert_eq!(stderr_offset, 0);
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
        // Phát lại cả phần trùng (kể cả khúc chồng một phần) rồi phần mới.
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e1".into(),
                stream: Stream::Stdout,
                offset: 0,
            }),
            b"abc",
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e1".into(),
                stream: Stream::Stdout,
                offset: 2,
            }),
            b"cdef",
        )
        .await;
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e1".into(),
                stream: Stream::Stdout,
                offset: 6,
            }),
            b"g",
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e1".into(),
                exit: exit_code(0),
            }),
            &[],
        )
        .await;
    });

    let (outs, exit) = collect_until_exit(&mut handle).await;
    assert_eq!(
        outs,
        vec![
            (Stream::Stdout, 3, b"def".to_vec()),
            (Stream::Stdout, 6, b"g".to_vec()),
        ]
    );
    assert_eq!(exit, exit_code(0));
    guest2.await.expect("guest 2 không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn noi_lai_khac_boot_id_bao_lost() {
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
        let mut wire = handshake_ok(port, "s1", &token, "boot-2", 1).await;
        assert!(
            wire.recv(Duration::from_millis(200)).await.is_none(),
            "hub không được Attach khi guest đổi boot_id"
        );
    });
    match next_event(&mut handle).await {
        ExecEvent::Lost { reason } => {
            assert!(
                reason.contains("khởi động lại"),
                "lý do Lost phải bằng tiếng Việt: {reason}"
            );
        }
        other => panic!("mong đợi Lost, nhận {other:?}"),
    }
    guest2.await.expect("guest 2 không panic");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn request_timeout_va_chua_ket_noi() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(120), Duration::from_millis(200));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();

    let start = Instant::now();
    let error = hub.health("s1").await.expect_err("chưa có guest");
    assert!(matches!(error, GuestdError::NotConnected), "nhận {error:?}");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(80) && elapsed < WAIT,
        "phải chờ hết hạn rồi NotConnected, elapsed={elapsed:?}"
    );

    let error = hub.health("phiên-chưa-bind").await.expect_err("chưa bind");
    assert!(matches!(error, GuestdError::NotBound));

    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let _ = wire.expect_request(WAIT).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
    });
    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
    let start = Instant::now();
    let error = hub.health("s1").await.expect_err("guest im lặng");
    assert!(matches!(error, GuestdError::Timeout), "nhận {error:?}");
    assert!(start.elapsed() >= Duration::from_millis(80));
    guest.abort();
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn gui_nhieu_du_lieu_thi_cho_guest_ghi_kip() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        let mut taken = Vec::new();
        // Hàng đợi của guest đầy ở lần 2, 3 và 5.
        for (turn, full) in [false, true, true, false, true].into_iter().enumerate() {
            let (id, op, payload) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::WriteStdin { .. }), "lần {turn}: {op:?}");
            if full {
                let message = "hàng đợi ghi stdin đã đầy".into();
                let code = ErrorCode::Busy;
                wire.reply_err(id, OpError { code, message }).await;
            } else {
                taken.extend(payload);
                wire.reply_ok(id, Reply::Done).await;
            }
        }
        taken
    });
    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
    for part in [&b"mot "[..], b"hai"] {
        hub.write_stdin_waiting("s1", "e1", part, false)
            .await
            .expect("chờ rồi gửi được");
    }
    // Người gõ phím thì được báo ngay.
    let refused = hub.write_stdin("s1", "e1", b"ba", false).await;
    assert!(
        matches!(&refused, Err(GuestdError::Rejected(error)) if error.code == ErrorCode::Busy),
        "{refused:?}"
    );
    assert_eq!(guest.await.expect("guest không panic"), b"mot hai");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn cac_op_tra_dung_kieu_va_loi_thanh_rejected() {
    let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
    let binding = hub.bind_session("s1").await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let record = ExecRecord {
        exec_id: "e1".into(),
        request_id: "r0".into(),
        tag: Some("call_1".into()),
        pid: 42,
        command: "echo hi".into(),
        cwd: "/tmp/work".into(),
        started_ms: 1000,
        state: ExecState::Running,
        stdout_len: 5,
        stderr_len: 2,
        pty: false,
        stdin_open: true,
    };
    let record_guest = record.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        for _ in 0..11 {
            let (id, op, payload) = wire.expect_request(WAIT).await;
            match op {
                Op::WriteStdin { exec_id, close } => {
                    assert_eq!(exec_id, "e1");
                    assert!(close);
                    assert_eq!(payload, b"in\n");
                    wire.reply_ok(id, Reply::Done).await;
                }
                Op::Signal { exec_id, signal } => {
                    assert_eq!(exec_id, "e1");
                    assert_eq!(signal, Signal::Term);
                    wire.reply_ok(id, Reply::Done).await;
                }
                Op::Resize {
                    exec_id,
                    rows,
                    cols,
                } => {
                    assert_eq!(exec_id, "e1");
                    assert_eq!((rows, cols), (24, 80));
                    wire.reply_ok(id, Reply::Done).await;
                }
                Op::ListExecs => {
                    wire.reply_ok(
                        id,
                        Reply::Execs {
                            execs: vec![record_guest.clone()],
                        },
                    )
                    .await;
                }
                Op::WatchStart { root, exclude_dirs } => {
                    assert_eq!(root, "/work");
                    assert_eq!(exclude_dirs, vec!["node_modules".to_string()]);
                    wire.reply_ok(
                        id,
                        Reply::Watching {
                            watch_id: "w1".into(),
                        },
                    )
                    .await;
                }
                Op::DrainChanges { watch_id } => {
                    assert_eq!(watch_id, "w1");
                    wire.reply_ok(
                        id,
                        Reply::Changes {
                            paths: vec!["a/b".into()],
                            overflow: false,
                        },
                    )
                    .await;
                }
                Op::WatchStop { watch_id } => {
                    assert_eq!(watch_id, "w1");
                    wire.reply_ok(id, Reply::Done).await;
                }
                Op::SyncCopy(req) => {
                    assert_eq!(req.src_root, "/work");
                    assert_eq!(req.dst_root, "/tmp/work");
                    assert_eq!(req.paths, vec!["a".to_string()]);
                    assert_eq!(req.delete, vec!["b".to_string()]);
                    wire.reply_ok(
                        id,
                        Reply::Synced(SyncCopyResult {
                            copied: 2,
                            deleted: 1,
                            errors: vec![("bad".into(), "lỗi".into())],
                        }),
                    )
                    .await;
                }
                Op::Health => {
                    wire.reply_ok(id, Reply::Health(sample_health())).await;
                }
                Op::Forget { exec_id } => {
                    assert_eq!(exec_id, "e1");
                    wire.reply_err(
                        id,
                        OpError {
                            code: ErrorCode::NotFound,
                            message: "không có exec".into(),
                        },
                    )
                    .await;
                }
                Op::Attach {
                    exec_id,
                    stdout_offset,
                    stderr_offset,
                } => {
                    assert_eq!(exec_id, "e9");
                    assert_eq!((stdout_offset, stderr_offset), (0, 0));
                    wire.reply_ok(
                        id,
                        Reply::Attached {
                            state: ExecState::Running,
                            dropped_stdout: 5,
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
                        b"tail",
                    )
                    .await;
                    wire.send(
                        Frame::Event(Event::Exit {
                            exec_id: "e9".into(),
                            exit: exit_code(0),
                        }),
                        &[],
                    )
                    .await;
                }
                other => panic!("op bất ngờ: {other:?}"),
            }
        }
    });

    hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
    hub.write_stdin("s1", "e1", b"in\n", true)
        .await
        .expect("write_stdin");
    hub.signal("s1", "e1", Signal::Term).await.expect("signal");
    hub.resize("s1", "e1", 24, 80).await.expect("resize");
    assert_eq!(
        hub.list_execs("s1").await.expect("list_execs"),
        vec![record]
    );
    let watch_id = hub
        .watch_start("s1", "/work", &["node_modules".to_string()])
        .await
        .expect("watch_start");
    assert_eq!(watch_id, "w1");
    let (paths, overflow) = hub.drain_changes("s1", "w1").await.expect("drain_changes");
    assert_eq!(paths, vec!["a/b".to_string()]);
    assert!(!overflow);
    hub.watch_stop("s1", "w1").await.expect("watch_stop");
    let synced = hub
        .sync_copy(
            "s1",
            SyncCopyRequest {
                src_root: "/work".into(),
                dst_root: "/tmp/work".into(),
                paths: vec!["a".into()],
                delete: vec!["b".into()],
            },
        )
        .await
        .expect("sync_copy");
    assert_eq!(
        synced,
        SyncCopyResult {
            copied: 2,
            deleted: 1,
            errors: vec![("bad".into(), "lỗi".into())],
        }
    );
    assert_eq!(hub.health("s1").await.expect("health"), sample_health());
    match hub.forget("s1", "e1").await.expect_err("phải Rejected") {
        GuestdError::Rejected(error) => assert_eq!(error.code, ErrorCode::NotFound),
        other => panic!("mong đợi Rejected, nhận {other:?}"),
    }
    let mut attached = hub.attach("s1", "e9").await.expect("attach");
    assert_eq!(attached.exec_id, "e9");
    assert!(attached.existing);
    let (outs, exit) = collect_until_exit(&mut attached).await;
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[0].0, Stream::Stdout);
    let marker = String::from_utf8(outs[0].2.clone()).expect("marker UTF-8");
    assert!(marker.contains("mất 5 byte"), "marker: {marker}");
    assert_eq!(outs[1], (Stream::Stdout, 5, b"tail".to_vec()));
    assert_eq!(exit, exit_code(0));
    guest.await.expect("guest giả không panic");
    hub.unregister_session("s1").await;
}
