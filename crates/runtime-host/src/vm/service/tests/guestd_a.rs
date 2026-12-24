use super::*;

#[test]
fn guestd_script_dich_vu_du_env_va_che_token_khi_log() {
    let token = "ab".repeat(32);
    let script = guestd_service_command(45678, &token, "s1");
    assert!(script.len() < 4096, "lệnh dịch vụ nvx tối đa 4096 byte");
    assert!(script.contains(&format!("{ENV_ADDR}=10.0.0.1:45678")));
    assert!(script.contains(&format!("{ENV_TOKEN}={token}")));
    assert!(script.contains(&format!("{ENV_SESSION}=s1")));
    assert!(
        script.contains(&format!("{GUEST_WORK_TARGET}/{SHARE_BINARY_REL}")),
        "{script}"
    );
    assert!(script.contains("exec env"));
    let safe = redact_guestd_secret(&script, &token);
    assert!(!safe.contains(&token), "log không được lộ token: {safe}");
    assert!(safe.contains("***"), "{safe}");
}

#[test]
fn guestd_tim_binary_theo_thu_tu_va_bao_loi_tieng_viet() {
    let tmp = test_tmp("guestd-bin");
    let root = VmRoot::with_runtime_root(tmp.join("data"), tmp.join("runtime"));
    let env_bin = tmp.join("env-guestd");
    let runtime_bin = root.runtime_root.join("guest").join("windagent-guestd");
    std::fs::create_dir_all(runtime_bin.parent().expect("parent")).expect("mkdir");
    std::fs::write(&env_bin, b"env").expect("write env");
    std::fs::write(&runtime_bin, b"runtime").expect("write runtime");
    assert_eq!(
        guestd_binary_path_with(&root, Some(env_bin.clone())).expect("env wins"),
        env_bin
    );
    assert_eq!(
        guestd_binary_path_with(&root, None).expect("runtime"),
        runtime_bin
    );
    std::fs::remove_file(&runtime_bin).expect("remove runtime");
    let error = guestd_binary_path_with(&root, None).expect_err("không có binary");
    assert!(error.contains("Không tìm thấy binary"), "{error}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn guestd_chep_binary_vao_share_bo_qua_khi_cung_noi_dung() {
    let tmp = test_tmp("guestd-copy");
    let work = tmp.join("work");
    std::fs::create_dir_all(&work).expect("mkdir");
    let source = tmp.join("src-guestd");
    std::fs::write(&source, b"guestd-binary-v1").expect("write src");
    install_guestd_binary(&work, &source).expect("copy 1");
    let dest = work.join(SHARE_BINARY_REL);
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        b"guestd-binary-v1"
    );
    // Cùng kích thước + nội dung: bỏ qua (không ghi đè dù đích chỉ đọc).
    let mut perms = std::fs::metadata(&dest).expect("meta").permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&dest, perms).expect("set readonly");
    install_guestd_binary(&work, &source).expect("skip same");
    let mut perms = std::fs::metadata(&dest).expect("meta").permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&dest, perms).expect("set writable");
    std::fs::write(&source, b"guestd-binary-v2").expect("write src 2");
    install_guestd_binary(&work, &source).expect("copy 2");
    assert_eq!(
        std::fs::read(&dest).expect("read dest"),
        b"guestd-binary-v2"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn guestd_bo_qua_preset_offline_va_thieu_binary_voi_ly_do() {
    let tmp = test_tmp("guestd-fallback");
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let mut offline = VmSpec {
        network: VmNetworkPreset::Offline,
        ..VmSpec::default()
    };
    assert!(
        !service
            .prepare_guestd_binding("s1", &mut offline, false)
            .await
    );
    assert_eq!(offline.guestd_port, None);
    assert!(!service.guestd.status("s1").connected);
    assert_eq!(
        service.guestd_state("s1").reason.as_deref(),
        Some("Preset mạng này chặn kênh daemon guest")
    );
    for network in [VmNetworkPreset::Offline, VmNetworkPreset::ProxyOnly] {
        let spec = VmSpec {
            network,
            ..VmSpec::default()
        };
        let (state, _) = service.guestd_feature_state("s1", &spec);
        assert_eq!(state, None);
        let features = windagent_vm_service::features::vm_features(
            &windagent_vm_service::features::FeatureInputs {
                state: VmState::Running,
                root: true,
                processors: 2,
                memory_mib: 2048,
                memory_capacity_mib: Some(4096),
                gui: false,
                gui_template_ready: false,
                gui_session: GuiSessionState::Off,
                display_connected: false,
                guestd: state,
                guestd_limitation: None,
                network,
            },
        );
        let guestd = features
            .iter()
            .find(|feature| feature.name == windagent_vm_api::VmFeatureName::Guestd)
            .expect("guestd feature");
        assert!(!guestd.supported && !guestd.active);
        assert_eq!(
            guestd.limitation.as_deref(),
            Some("Preset mạng này chặn kênh daemon guest")
        );
    }

    let missing_binary = guestd_binary_path_with(&root, None).expect_err("không có binary");
    assert!(
        missing_binary.contains("Không tìm thấy binary"),
        "{missing_binary}"
    );
    let features = windagent_vm_service::features::vm_features(
        &windagent_vm_service::features::FeatureInputs {
            state: VmState::Running,
            root: true,
            processors: 2,
            memory_mib: 2048,
            memory_capacity_mib: Some(4096),
            gui: false,
            gui_template_ready: false,
            gui_session: GuiSessionState::Off,
            display_connected: false,
            guestd: None,
            guestd_limitation: Some(missing_binary),
            network: VmNetworkPreset::Default,
        },
    );
    let guestd = features
        .iter()
        .find(|feature| feature.name == windagent_vm_api::VmFeatureName::Guestd)
        .expect("guestd feature");
    assert!(!guestd.supported && !guestd.active);
    assert!(
        guestd
            .limitation
            .as_deref()
            .unwrap_or_default()
            .contains("Không tìm thấy binary")
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn guestd_hai_exec_dong_thoi_nhan_dung_output_va_exit() {
    let service = Arc::new(test_service("guestd-concurrent"));
    let sid = "s1";
    let mut output_tap = service.subscribe_exec_output();
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        for _ in 0..2 {
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(req) = op else {
                panic!("mong đợi Spawn, nhận {op:?}");
            };
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: format!("e-{}", req.request_id),
                    pid: 10,
                    existing: false,
                },
            )
            .await;
        }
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
            b"err",
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e-r1".into(),
                exit: exit_info(Some(0), None),
            }),
            &[],
        )
        .await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e-r2".into(),
                exit: exit_info(Some(7), None),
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
    let (first, second) = tokio::join!(
        service.exec_via_guestd(
            sid,
            guestd_spawn_for_test("r1"),
            Duration::from_secs(10),
            None,
            CancellationToken::new(),
            None,
        ),
        service.exec_via_guestd(
            sid,
            guestd_spawn_for_test("r2"),
            Duration::from_secs(10),
            None,
            CancellationToken::new(),
            None,
        ),
    );
    let first = first.expect("exec r1");
    let second = second.expect("exec r2");
    assert_eq!(first.stdout, b"one ");
    assert!(first.stderr.is_empty());
    assert_eq!(first.exit_code, Some(0));
    assert!(second.stdout.is_empty());
    assert_eq!(second.stderr, b"err");
    assert_eq!(second.exit_code, Some(7));
    let mut tapped = Vec::new();
    for _ in 0..2 {
        tapped.push(
            tokio::time::timeout(WAIT, output_tap.recv())
                .await
                .expect("output tap timeout")
                .expect("output tap closed"),
        );
    }
    assert!(
        tapped.contains(&("s1".to_string(), "e-r1".to_string(), "one ".to_string())),
        "{tapped:?}"
    );
    assert!(
        tapped.contains(&("s1".to_string(), "e-r2".to_string(), "err".to_string())),
        "{tapped:?}"
    );
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

#[tokio::test]
async fn guestd_cancel_gui_signal_term_va_tra_user_cancelled() {
    let service = Arc::new(test_service("guestd-cancel"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (spawned_tx, spawned_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 1,
                existing: false,
            },
        )
        .await;
        let _ = spawned_tx.send(());
        let (id, op, _) = wire.expect_request(WAIT).await;
        match op {
            Op::Signal { exec_id, signal } => {
                assert_eq!(exec_id, "e1");
                assert_eq!(signal, Signal::Term);
            }
            other => panic!("mong đợi Signal, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e1".into(),
                exit: exit_info(None, Some(15)),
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
    let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
    let exec_service = Arc::clone(&service);
    let exec_task = tokio::spawn(async move {
        exec_service
            .exec_via_guestd(
                sid,
                guestd_spawn_for_test("r-cancel"),
                Duration::from_secs(10),
                None,
                CancellationToken::new(),
                Some(control_rx),
            )
            .await
    });
    spawned_rx.await.expect("spawned");
    let (reply_tx, reply_rx) = oneshot::channel();
    control_tx
        .send(ExecRequest::Cancel { reply: reply_tx })
        .expect("gửi cancel");
    assert!(reply_rx.await.expect("cancel reply"));
    let outcome = exec_task.await.expect("task").expect("outcome");
    assert!(outcome.user_cancelled);
    assert_eq!(outcome.exit_code, None);
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

#[tokio::test]
async fn guestd_stdin_di_qua_write_stdin() {
    let service = Arc::new(test_service("guestd-stdin"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (spawned_tx, spawned_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 2,
                existing: false,
            },
        )
        .await;
        let _ = spawned_tx.send(());
        let (id, op, payload) = wire.expect_request(WAIT).await;
        match op {
            Op::WriteStdin { exec_id, close } => {
                assert_eq!(exec_id, "e1");
                assert!(close);
                assert_eq!(payload, b"hi\n");
            }
            other => panic!("mong đợi WriteStdin, nhận {other:?}"),
        }
        wire.reply_ok(id, Reply::Done).await;
        wire.send(
            Frame::Event(Event::Exit {
                exec_id: "e1".into(),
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
    let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
    let exec_service = Arc::clone(&service);
    let exec_task = tokio::spawn(async move {
        exec_service
            .exec_via_guestd(
                sid,
                guestd_spawn_for_test("r-stdin"),
                Duration::from_secs(10),
                None,
                CancellationToken::new(),
                Some(control_rx),
            )
            .await
    });
    spawned_rx.await.expect("spawned");
    let (reply_tx, reply_rx) = oneshot::channel();
    control_tx
        .send(ExecRequest::Stdin {
            data: b"hi\n".to_vec(),
            close: true,
            deadline: Instant::now() + Duration::from_secs(2),
            reply: reply_tx,
        })
        .expect("gửi stdin");
    assert_eq!(
        reply_rx.await.expect("stdin reply"),
        Ok((3, false)),
        "stdin chấp nhận đủ byte và đóng"
    );
    let outcome = exec_task.await.expect("task").expect("outcome");
    assert_eq!(outcome.exit_code, Some(0));
    guest.await.expect("guest không panic");
    service.guestd.unregister_session(sid).await;
}

#[tokio::test]
async fn guestd_tai_nguyen_va_dich_vu_tra_loi_duong_ranh() {
    let service = Arc::new(test_service("guestd-control"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (spawned_tx, spawned_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 5,
                existing: false,
            },
        )
        .await;
        let _ = spawned_tx.send(());
        let _ = wire.recv(Duration::from_secs(3)).await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
    let exec_service = Arc::clone(&service);
    let exec_task = tokio::spawn(async move {
        exec_service
            .exec_via_guestd(
                sid,
                guestd_spawn_for_test("r-control"),
                Duration::from_secs(10),
                None,
                CancellationToken::new(),
                Some(control_rx),
            )
            .await
    });
    spawned_rx.await.expect("spawned");
    for _ in 0..100 {
        if service.guestd.has_handle(sid, "e1") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (reply_tx, reply_rx) = oneshot::channel();
    control_tx
        .send(ExecRequest::Resources {
            online_cpus: Some(2),
            memory: None,
            deadline: Instant::now() + Duration::from_secs(2),
            reply: reply_tx,
        })
        .expect("gửi resources");
    let resources_error = reply_rx
        .await
        .expect("resources reply")
        .expect_err("resources phải tra lời đường rảnh");
    assert!(resources_error.contains("đường rảnh"), "{resources_error}");
    let (reply_tx, reply_rx) = oneshot::channel();
    control_tx
        .send(ExecRequest::Service {
            request: ServiceRequest::List,
            deadline: Instant::now() + Duration::from_secs(2),
            reply: reply_tx,
        })
        .expect("gửi service");
    let service_error = reply_rx
        .await
        .expect("service reply")
        .expect_err("service phải tra lời đường rảnh");
    assert!(service_error.contains("đường rảnh"), "{service_error}");
    service.guestd.unregister_session(sid).await;
    let _ = exec_task.await;
    guest.await.expect("guest không panic");
}

#[tokio::test]
async fn guestd_lost_tra_loi_ro_va_khong_tu_chay_lai() {
    let service = Arc::new(test_service("guestd-lost"));
    let sid = "s1";
    let binding = service.guestd.bind_session(sid).await.expect("bind");
    let port = binding.port;
    let token = binding.token.clone();
    let (spawned_tx, spawned_rx) = oneshot::channel();
    let guest = tokio::spawn(async move {
        let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
        let (id, op, _) = wire.expect_request(WAIT).await;
        assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
        wire.reply_ok(
            id,
            Reply::Spawned {
                exec_id: "e1".into(),
                pid: 3,
                existing: false,
            },
        )
        .await;
        let _ = spawned_tx.send(());
        let _ = wire.recv(Duration::from_secs(3)).await;
    });
    service
        .guestd
        .wait_connected(sid, WAIT)
        .await
        .expect("connected");
    let exec_service = Arc::clone(&service);
    let exec_task = tokio::spawn(async move {
        exec_service
            .exec_via_guestd(
                sid,
                guestd_spawn_for_test("r-lost"),
                Duration::from_secs(10),
                None,
                CancellationToken::new(),
                None,
            )
            .await
    });
    spawned_rx.await.expect("spawned");
    for _ in 0..100 {
        if service.guestd.has_handle(sid, "e1") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        service.guestd.has_handle(sid, "e1"),
        "handle phải đã được tạo"
    );
    service.guestd.unregister_session(sid).await;
    let error = exec_task
        .await
        .expect("task")
        .expect_err("Lost phải trả lỗi");
    assert!(error.contains("Mất kết nối daemon guest"), "{error}");
    assert!(error.contains("không được tự chạy lại"), "{error}");
    guest.await.expect("guest không panic");
}
