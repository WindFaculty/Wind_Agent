use super::*;

#[tokio::test]
async fn guestd_sync_before_khong_day_duong_dan_dang_dirty_len_guest() {
    let tmp = test_tmp("guestd-sync-before");
    let root = VmRoot::new(tmp.join("data"));
    let service = Arc::new(VmService::new(root.clone()));
    let sid = "s1";
    let paths = root.session_paths(sid).expect("paths");
    paths.create_dirs().expect("mkdir");
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    std::fs::write(ws.join("a.txt"), b"v1").expect("write ws");
    std::fs::write(paths.work_dir().join("a.txt"), b"v1").expect("write work");
    service.manager().stage_manifest(sid, &ws).expect("stage");
    std::thread::sleep(Duration::from_millis(10));
    std::fs::write(ws.join("a.txt"), b"host-edit").expect("host sửa");
    std::fs::write(paths.work_dir().join("a.txt"), b"guest-edit").expect("guest sửa");

    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::DrainChanges { watch_id } => assert_eq!(watch_id, "w1"),
            other => panic!("mong đợi DrainChanges, nhận {other:?}"),
        }
        wire.reply_ok(
            id,
            Reply::Changes {
                paths: vec!["a.txt".to_string()],
                overflow: false,
            },
        )
        .await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        let Op::SyncCopy(request) = op else {
            panic!("mong đợi SyncCopy, nhận {op:?}");
        };
        wire.reply_ok(
            id,
            Reply::Synced(SyncCopyResult {
                copied: 1,
                deleted: 0,
                errors: Vec::new(),
            }),
        )
        .await;
        request
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    service.update_guestd_state(sid, |state| {
        state.watch_id = Some("w1".to_string());
        state.boot_id = Some("boot-1".to_string());
    });
    service
        .sync_host_to_vm_guestd(sid, &ws, VmSyncTrigger::Exec)
        .await
        .expect("sync_before");
    let pulled = guest.await.expect("guest");
    assert_eq!(pulled.src_root, "/tmp/work");
    assert_eq!(pulled.dst_root, "/work");
    assert_eq!(pulled.paths, vec!["a.txt".to_string()]);
    assert!(
        pulled.dst_root != "/tmp/work",
        "đường dẫn guest đang đổi không được đẩy ngược lại /tmp/work"
    );
    let entries = service.sync_log(sid, 10);
    assert!(entries.iter().any(|entry| {
        entry.direction == VmSyncDirection::HostToVm
            && entry.trigger == VmSyncTrigger::Exec
            && entry.error.is_none()
    }));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn guestd_watch_overflow_chay_rsync_toan_cay_qua_spawn_va_bat_lai_watch() {
    let tmp = test_tmp("guestd-overflow");
    let root = VmRoot::new(tmp.join("data"));
    let service = Arc::new(VmService::new(root.clone()));
    let sid = "s1";
    let paths = root.session_paths(sid).expect("paths");
    paths.create_dirs().expect("mkdir");
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::DrainChanges { watch_id } => assert_eq!(watch_id, "w1"),
            other => panic!("mong đợi DrainChanges, nhận {other:?}"),
        }
        wire.reply_ok(
            id,
            Reply::Changes {
                paths: vec!["x".to_string()],
                overflow: true,
            },
        )
        .await;
        // Watch mới bật TRƯỚC rsync toàn cây (không mất thay đổi trong lúc rsync).
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::WatchStop { watch_id } => assert_eq!(watch_id, "w1"),
            other => panic!("mong đợi WatchStop, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::WatchStart { root, exclude_dirs } => {
                assert_eq!(root, "/tmp/work");
                for name in ["target", "node_modules", ".windagent-cache", ".windagent"] {
                    assert!(
                        exclude_dirs.iter().any(|dir| dir == name),
                        "thiếu exclude {name}: {exclude_dirs:?}"
                    );
                }
            }
            other => panic!("mong đợi WatchStart, nhận {other:?}"),
        }
        wire.reply_ok(
            id,
            Reply::Watching {
                watch_id: "w2".into(),
            },
        )
        .await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        let Op::Spawn(request) = op else {
            panic!("mong đợi Spawn rsync, nhận {op:?}");
        };
        assert!(request.command.contains("rsync"), "{}", request.command);
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "sync-1".into(),
                pid: 4,
                existing: false,
            },
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "sync-1".into(),
                exit: exit_info(Some(0), None),
            }),
            &[],
        )
        .await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    service.update_guestd_state(sid, |state| {
        state.watch_id = Some("w1".to_string());
        state.boot_id = Some("boot-1".to_string());
    });
    service
        .sync_vm_to_work_guestd(sid, VmSyncTrigger::Exec)
        .await
        .expect("sync_after overflow");
    guest.await.expect("guest không panic");
    assert_eq!(
        service.guestd_state(sid).watch_id.as_deref(),
        Some("w2"),
        "watch phải được bật lại khi đồng bộ toàn cây"
    );
    let entries = service.sync_log(sid, 10);
    assert!(entries.iter().any(|entry| {
        entry.direction == VmSyncDirection::VmToWork
            && entry.trigger == VmSyncTrigger::Exec
            && entry.error.is_none()
    }));
    service.guestd.unregister_session(sid).await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn dinh_tuyen_exec_moi_nhat_bo_qua_exec_guestd() {
    let service = test_service("guestd-route");
    let (_nvx_id, mut nvx_rx, _nvx_guard) = register_fake(&service, "s1", "s1", "nvx-cmd", 1);
    let (_guestd_id, mut guestd_rx, _guestd_guard) = service.exec_registry.register(NewExec {
        owner_session_id: "s1".to_string(),
        session_id: SessionId::from("s1"),
        tool_call_id: Some(ToolCallId::from("call-g")),
        command: "guestd-cmd".to_string(),
        cwd_guest: "/tmp/work".to_string(),
        started_ms: 100,
        guestd: true,
    });
    let control = service
        .exec_registry
        .latest_control("s1")
        .expect("phải có exec nvx cũ");
    let (reply_tx, _reply_rx) = oneshot::channel();
    control
        .send(ExecRequest::Cancel { reply: reply_tx })
        .expect("gửi vào control nvx");
    assert!(
        matches!(nvx_rx.try_recv(), Ok(ExecRequest::Cancel { .. })),
        "exec nvx phải nhận yêu cầu, không phải exec guestd mới hơn"
    );
    assert!(
        guestd_rx.try_recv().is_err(),
        "control của exec guestd không được dùng định tuyến tài nguyên/dịch vụ"
    );
}

#[test]
fn guestd_token_luu_doc_nguyen_tu_va_bo_file_hong() {
    let tmp = test_tmp("guestd-token");
    let manager = VmManager::new(VmRoot::new(tmp.join("data")));
    let token = "ab".repeat(32);
    write_guestd_token(&manager, "s1", &token).expect("ghi token");
    let path = manager
        .paths("s1")
        .expect("paths")
        .dir()
        .join(GUESTD_TOKEN_FILE);
    assert_eq!(
        std::fs::read_to_string(&path).expect("đọc token").trim(),
        token
    );
    assert!(
        !std::fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".tmp")),
        "ghi nguyên tử không để lại tệp tạm"
    );
    assert_eq!(
        read_guestd_token(&manager, "s1").as_deref(),
        Some(token.as_str())
    );
    std::fs::write(&path, "khong-phai-token").expect("ghi file hỏng");
    assert_eq!(read_guestd_token(&manager, "s1"), None);
    assert!(write_guestd_token(&manager, "s1", "ngan").is_err());
    remove_guestd_token(&manager, "s1");
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn guestd_gan_lai_dung_token_cu_va_cho_noi_lai_khong_doi_dich_vu() {
    let tmp = test_tmp("guestd-reattach");
    let root = VmRoot::new(tmp.join("data"));
    let first_service = VmService::new(root.clone());
    let first = first_service
        .bind_guestd_session("s1", None, false)
        .await
        .expect("bind lần đầu");
    assert_eq!(
        read_guestd_token(&first_service.manager, "s1").as_deref(),
        Some(first.token.as_str())
    );
    first_service.guestd.unregister_session("s1").await;

    let service = VmService::new(root.clone());
    let restored = service
        .bind_guestd_session("s1", Some(first.port), true)
        .await
        .expect("bind lại bằng token đã lưu");
    assert_eq!(restored.port, first.port);
    assert_eq!(restored.token, first.token, "phải dùng lại đúng token cũ");
    assert!(service.guestd_state("s1").reused_token);

    let port = restored.port;
    let token = restored.token.clone();
    let guest = tokio::spawn(async move {
        let _wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    assert!(
        service.wait_guestd_reused_token("s1", WAIT).await,
        "daemon nối lại kịp thì không được khởi động lại dịch vụ"
    );
    assert!(service.guestd_connected("s1"));
    guest.abort();
    service.guestd.unregister_session("s1").await;

    // Token tệp bị xóa khi dọn phiên VM.
    let path = service
        .manager
        .paths("s1")
        .expect("paths")
        .dir()
        .join(GUESTD_TOKEN_FILE);
    assert!(path.exists());
    service.cleanup_session("s1").await;
    assert!(!path.exists(), "cleanup_session phải xóa token guestd");

    // Quá hạn thì trả false và tắt cờ tái sử dụng để caller chạy lại dịch vụ.
    let service = VmService::new(root);
    write_guestd_token(&service.manager, "s1", &first.token).expect("ghi lại token");
    let restored = service
        .bind_guestd_session("s1", Some(first.port), true)
        .await
        .expect("bind lại lần nữa");
    assert!(service.guestd_state("s1").reused_token);
    assert!(
        !service
            .wait_guestd_reused_token("s1", Duration::from_millis(50))
            .await
    );
    assert!(!service.guestd_state("s1").reused_token);
    assert_eq!(restored.token, first.token);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn guestd_vm_boot_moi_cap_token_moi_va_khong_cho_15_giay() {
    let tmp = test_tmp("guestd-fresh-boot");
    let root = VmRoot::new(tmp.join("data"));
    let first_service = VmService::new(root.clone());
    let first = first_service
        .bind_guestd_session("s1", None, false)
        .await
        .expect("bind lần đầu");
    first_service.guestd.unregister_session("s1").await;

    // VM vừa dừng/boot lại (was_running = false): không đọc token đã lưu.
    let service = VmService::new(root.clone());
    let fresh = service
        .bind_guestd_session("s1", Some(first.port), false)
        .await
        .expect("bind sau boot mới");
    assert_eq!(fresh.port, first.port, "giữ cổng đã mở trong firewall");
    assert_ne!(fresh.token, first.token, "VM boot mới phải nhận token mới");
    assert!(!service.guestd_state("s1").reused_token);
    assert_eq!(
        read_guestd_token(&service.manager, "s1").as_deref(),
        Some(fresh.token.as_str()),
        "tệp token phải được cập nhật token mới"
    );
    let started = Instant::now();
    assert!(
        !service
            .wait_guestd_reused_token("s1", Duration::from_secs(15))
            .await
    );
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "không được chờ daemon cũ khi VM vừa boot mới: {:?}",
        started.elapsed()
    );
    service.guestd.unregister_session("s1").await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn guestd_ket_noi_lai_sau_han_duoc_dung_luon_khong_dung_dich_vu() {
    let service = Arc::new(test_service("guestd-adopt"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    service.update_guestd_state(sid, |state| {
        state.reused_token = true;
        state.reason = Some("lỗi cũ".to_string());
        state.failed_for_run = true;
    });
    assert!(
        !service
            .wait_guestd_reused_token(sid, Duration::from_millis(30))
            .await
    );
    let guest = tokio::spawn(async move {
        let _wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    service.update_guestd_state(sid, |state| {
        state.watch_id = Some("w1".to_string());
        state.boot_id = Some("boot-1".to_string());
        state.failed_for_run = true;
    });
    assert!(
        service.adopt_connected_guestd(sid).await,
        "daemon vừa nối lại phải được dùng luôn"
    );
    let state = service.guestd_state(sid);
    assert_eq!(state.reason, None);
    assert!(!state.failed_for_run);
    guest.abort();
    service.guestd.unregister_session(sid).await;
}

#[test]
fn guestd_request_id_moi_la_uuid_cho_moi_lan_spawn() {
    let first = new_guestd_request_id();
    let second = new_guestd_request_id();
    assert_ne!(first, second);
    assert!(uuid::Uuid::parse_str(&first).is_ok(), "{first}");
    assert!(uuid::Uuid::parse_str(&second).is_ok(), "{second}");
}
