use super::*;

#[tokio::test]
async fn hai_set_memory_dong_thoi_khong_xen_ke_buoc() {
    let service = test_service("memory-serial");
    let lock = service.resource_lock("s1").await;
    let log = Arc::new(StdMutex::new(Vec::new()));
    let state = MemoryState {
        capacity_bytes: 4096 << 20,
        active_bytes: 2048 << 20,
        plugged_bytes: 0,
    };
    let ops_a = FakeMemoryOps {
        label: "A",
        state,
        log: Arc::clone(&log),
    };
    let ops_b = FakeMemoryOps {
        label: "B",
        state,
        log: Arc::clone(&log),
    };
    let (result_a, result_b) = tokio::join!(
        set_memory_serialized(lock.as_ref(), &ops_a, 2560),
        set_memory_serialized(lock.as_ref(), &ops_b, 3072),
    );
    result_a.expect("A xong");
    result_b.expect("B xong");
    let events = log.lock().expect("log poisoned").clone();
    assert!(events.len() >= 4, "{events:?}");
    for label in ["A", "B"] {
        assert_eq!(
            events
                .iter()
                .filter(|event| event.starts_with(&format!("{label}:query")))
                .count(),
            1,
            "mỗi lần set_memory query đúng một lần: {events:?}"
        );
    }
    let transitions = events
        .windows(2)
        .filter(|pair| pair[0].split(':').next() != pair[1].split(':').next())
        .count();
    assert_eq!(
        transitions, 1,
        "hai lần set_memory đồng thời không được xen kẽ bước: {events:?}"
    );
}

#[test]
fn autoscale_tang_gap_doi_sau_3_mau_cao_lien_tiep_va_khong_vuot_possible() {
    let start = Instant::now();
    let mut state = AutoscaleState::default();
    let mut now = start;
    for sample in 0..2 {
        let (next, decision) = autoscale_step(&state, 75.1, 2, 8, now);
        assert_eq!(decision, None, "mẫu {sample} chưa đủ 3 mẫu");
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
    let (next, decision) = autoscale_step(&state, 80.0, 2, 8, now);
    assert_eq!(decision, Some(4), "3 mẫu > 75% phải nhân đôi 2 → 4");
    assert_eq!(
        next.cooldown_until,
        Some(now + AUTOSCALE_COOLDOWN),
        "phải bắt đầu cooldown 60 s"
    );
    assert_eq!(next.high_streak, 0, "đổi xong phải xoá chuỗi đếm");

    let mut state = AutoscaleState::default();
    let mut now = start;
    for _ in 0..2 {
        let (next, decision) = autoscale_step(&state, 90.0, 6, 8, now);
        assert_eq!(decision, None);
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
    let (_, decision) = autoscale_step(&state, 90.0, 6, 8, now);
    assert_eq!(decision, Some(8), "nhân đôi 6 → 12 phải kẹp về possible 8");

    // Đã ở possible: không còn quyết định đổi.
    let mut state = AutoscaleState::default();
    let mut now = start;
    for _ in 0..3 {
        let (next, decision) = autoscale_step(&state, 99.0, 8, 8, now);
        assert_eq!(decision, None);
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
}

#[test]
fn autoscale_giam_mot_sau_30_mau_thap_va_toi_thieu_1() {
    let start = Instant::now();
    let mut state = AutoscaleState::default();
    let mut now = start;
    for sample in 0..29 {
        let (next, decision) = autoscale_step(&state, 24.9, 4, 8, now);
        assert_eq!(decision, None, "mẫu {sample} chưa đủ 30 mẫu");
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
    let (next, decision) = autoscale_step(&state, 20.0, 4, 8, now);
    assert_eq!(decision, Some(3), "30 mẫu < 25% phải bớt 1");
    assert_eq!(next.low_streak, 0);
    assert!(next.cooldown_until.is_some());

    let mut state = AutoscaleState::default();
    let mut now = start;
    for _ in 0..29 {
        let (next, decision) = autoscale_step(&state, 10.0, 2, 8, now);
        assert_eq!(decision, None, "mẫu trước mẫu thứ 30");
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
    let (_, decision) = autoscale_step(&state, 10.0, 2, 8, now);
    assert_eq!(decision, Some(1), "2 → 1");

    let mut state = AutoscaleState::default();
    let mut now = start;
    for _ in 0..30 {
        let (next, decision) = autoscale_step(&state, 1.0, 1, 8, now);
        assert_eq!(decision, None, "không được giảm dưới 1");
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
}

#[test]
fn autoscale_cooldown_60s_va_nguong_bien_khong_doi() {
    let start = Instant::now();
    // 2 mẫu cao, 1 mẫu giữa → chuỗi đứt, không đổi.
    let mut state = AutoscaleState::default();
    let (state1, decision) = autoscale_step(&state, 90.0, 2, 8, start);
    assert_eq!(decision, None);
    let (state2, decision) = autoscale_step(&state1, 90.0, 2, 8, start + AUTOSCALE_SAMPLE_INTERVAL);
    assert_eq!(decision, None);
    let (state3, decision) =
        autoscale_step(&state2, 75.0, 2, 8, start + AUTOSCALE_SAMPLE_INTERVAL * 2);
    assert_eq!(decision, None);
    state = state3;
    assert_eq!(state.high_streak, 0, "đúng ngưỡng 75% không phải mẫu cao");
    let (state4, _) = autoscale_step(&state, 25.0, 4, 8, start + AUTOSCALE_SAMPLE_INTERVAL * 3);
    assert_eq!(state4.low_streak, 0, "đúng ngưỡng 25% không phải mẫu thấp");

    // Kích hoạt tăng tại T.
    let t_trigger = start + AUTOSCALE_SAMPLE_INTERVAL * 2;
    let mut state = AutoscaleState::default();
    let mut decision = None;
    for i in 0..3 {
        let (next, outcome) =
            autoscale_step(&state, 80.0, 2, 8, start + AUTOSCALE_SAMPLE_INTERVAL * i);
        state = next;
        decision = outcome;
    }
    assert_eq!(decision, Some(4));
    // Trong 60 s: các mẫu cao bị bỏ qua, không đổi và không tích luỹ chuỗi.
    for i in 1..=5 {
        let now = t_trigger + AUTOSCALE_SAMPLE_INTERVAL * i;
        let (next, outcome) = autoscale_step(&state, 90.0, 4, 8, now);
        assert_eq!(outcome, None, "còn trong cooldown tại {i}");
        assert_eq!(next.high_streak, 0);
        state = next;
    }
    // Hết cooldown tại +60 s: cần đủ 3 mẫu cao mới đổi tiếp.
    let t_after = t_trigger + AUTOSCALE_COOLDOWN;
    let (next, outcome) = autoscale_step(&state, 90.0, 4, 8, t_after);
    assert_eq!(outcome, None);
    let (next, outcome) = autoscale_step(&next, 90.0, 4, 8, t_after + AUTOSCALE_SAMPLE_INTERVAL);
    assert_eq!(outcome, None);
    let (_, outcome) = autoscale_step(&next, 90.0, 4, 8, t_after + AUTOSCALE_SAMPLE_INTERVAL * 2);
    assert_eq!(outcome, Some(8), "hết cooldown và đủ 3 mẫu thì tăng tiếp");
}

#[tokio::test]
async fn set_resources_dinh_tuyen_qua_exec_moi_nhat_khi_co_lenh_dang_chay() {
    let service = test_service("resources-exec");
    let lock = service.vm_lock("s1").await;
    let guard = lock.lock().await;
    let (_id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
    let (_id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
    let expected = VmResourceState {
        online_cpus: 3,
        possible_cpus: 8,
        mem_total_kib: 2048 * 1024,
        mem_available_kib: 1024 * 1024,
    };
    let responder = tokio::spawn(async move {
        match rx2.recv().await {
            Some(ExecRequest::Resources {
                online_cpus,
                memory,
                deadline,
                reply,
            }) => {
                assert_eq!(online_cpus, Some(3));
                assert_eq!(memory, None);
                assert!(deadline > Instant::now());
                let _ = reply.send(Ok(expected));
            }
            _ => panic!("expected resources on latest exec"),
        }
    });
    assert_eq!(service.set_resources("s1", Some(3)).await, Ok(expected));
    responder.await.expect("responder");
    assert!(
        rx1.try_recv().is_err(),
        "exec cũ không được nhận yêu cầu tài nguyên"
    );
    drop(guard);
}

#[tokio::test]
async fn set_resources_khi_vm_ranh_khong_gui_qua_exec_registry_va_bao_loi_ro() {
    let service = test_service("resources-idle");
    let (_id, mut rx, _g) = register_fake(&service, "s1", "s1", "idle-cmd", 1);
    // Không giữ khóa VM: đường rảnh chạy manager.set_resources; phiên
    // chưa có VM nên lỗi NotFound rõ ràng, không đụng tới exec registry.
    let result = service
        .set_resources_waiting("s1", Some(1), Duration::from_millis(50))
        .await;
    assert_eq!(result, Err(ErrorCode::NotFound));
    assert!(
        rx.try_recv().is_err(),
        "đường rảnh không được gửi yêu cầu qua control exec"
    );
}

#[tokio::test]
async fn set_resources_khoa_ban_khong_co_exec_thu_lai_roi_timeout() {
    let service = test_service("resources-busy");
    let lock = service.vm_lock("s1").await;
    let guard = lock.lock().await;
    let result = service
        .set_resources_waiting("s1", Some(2), Duration::from_millis(50))
        .await;
    assert_eq!(result, Err(ErrorCode::Timeout));
    drop(guard);
}

#[tokio::test]
async fn doi_ram_dinh_tuyen_qua_exec_moi_nhat_khi_co_lenh_dang_chay() {
    let service = test_service("memory-exec");
    let lock = service.vm_lock("s1").await;
    let guard = lock.lock().await;
    let (_id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
    let (_id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
    let change = MemoryChange::new(2 << 30, 128 << 20, MemoryAction::Add);
    let expected = VmResourceState {
        online_cpus: 2,
        possible_cpus: 2,
        mem_total_kib: 2176 * 1024,
        mem_available_kib: 1024 * 1024,
    };
    let responder = tokio::spawn(async move {
        match rx2.recv().await {
            Some(ExecRequest::Resources {
                online_cpus,
                memory,
                deadline,
                reply,
            }) => {
                assert_eq!(online_cpus, None);
                assert_eq!(memory, Some(change));
                assert!(deadline > Instant::now());
                let _ = reply.send(Ok(expected));
            }
            _ => panic!("expected memory resources on latest exec"),
        }
    });
    let state = service
        .apply_resource_waiting("s1", None, Some(change), Duration::from_millis(50))
        .await
        .expect("memory route");
    assert_eq!(state, expected);
    responder.await.expect("responder");
    assert!(
        rx1.try_recv().is_err(),
        "exec cũ không được nhận yêu cầu đổi RAM"
    );
    drop(guard);
}

#[tokio::test]
async fn doi_ram_khi_vm_ranh_khong_gui_qua_exec_registry_va_bao_loi_ro() {
    let service = test_service("memory-idle");
    let (_id, mut rx, _g) = register_fake(&service, "s1", "s1", "idle-cmd", 1);
    let change = MemoryChange::new(2 << 30, 128 << 20, MemoryAction::Add);
    let error = service
        .apply_resource_waiting("s1", None, Some(change), Duration::from_millis(50))
        .await
        .expect_err("phiên chưa có VM");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        rx.try_recv().is_err(),
        "đường rảnh không được gửi yêu cầu qua control exec"
    );
}

#[test]
fn capacity_ram_mac_dinh_theo_ram_host_va_tran() {
    assert_eq!(default_memory_capacity_mib(2048, 32_768), 8192);
    assert_eq!(
        default_memory_capacity_mib(4096, 16_384),
        12_288,
        "không vượt 75% RAM vật lý host"
    );
    assert_eq!(
        default_memory_capacity_mib(4096, 65_536),
        16_384,
        "trần 16384 MiB"
    );
    assert_eq!(default_memory_capacity_mib(1024, 65_536), 4096);
    assert_eq!(
        default_memory_capacity_mib(4096, 4096),
        4096,
        "host nhỏ thì ít nhất bằng RAM boot"
    );
    assert_eq!(
        default_memory_capacity_mib(1000, 0),
        1024,
        "bội 128 và không dưới RAM boot"
    );
    assert_eq!(default_memory_capacity_mib(2048, 5000), 3712);
}

#[test]
fn effective_spec_lam_tron_ram_len_boi_128() {
    let session = VmSettings {
        ram_mib: SafeU64::new(1000),
        ram_max_mib: Some(SafeU64::new(2500)),
        ..VmSettings::default()
    };
    let spec = VmService::effective_spec(None, Some(&session));
    assert_eq!(spec.memory_mib, 1024, "RAM boot 1000 MiB làm tròn lên 1024");
    assert_eq!(
        spec.memory_capacity_mib,
        Some(2560),
        "capacity 2500 MiB làm tròn lên 2560"
    );
    let spec = VmService::effective_spec(None, None);
    assert!(spec.memory_mib.is_multiple_of(128));
}

#[test]
fn effective_spec_dat_capacity_ram_va_root_mac_dinh_bat() {
    let spec = VmService::effective_spec(None, None);
    assert!(spec.root_workload, "root mặc định bật");
    assert!(spec.autoscale_memory, "tự co giãn RAM mặc định bật");
    let capacity = spec.memory_capacity_mib.expect("capacity");
    assert!(capacity >= spec.memory_mib);
    assert_eq!(capacity % 128, 0);

    let session = VmSettings {
        ram_mib: SafeU64::new(2048),
        ram_max_mib: Some(SafeU64::new(6144)),
        root_workload: false,
        ..VmSettings::default()
    };
    let spec = VmService::effective_spec(None, Some(&session));
    assert_eq!(spec.memory_mib, 2048);
    assert_eq!(spec.memory_capacity_mib, Some(6144));
    assert!(!spec.root_workload, "vẫn tắt root được");
}

#[test]
fn autoscale_ram_tang_512_sau_3_mau_thap_va_khong_vuot_capacity() {
    let start = Instant::now();
    let mut state = MemoryAutoscaleState::default();
    let mut now = start;
    for sample in 0..2 {
        let (next, decision) = memory_autoscale_step(&state, 14.9, 2048, 4096, now);
        assert_eq!(decision, None, "mẫu {sample} chưa đủ 3 mẫu");
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
    }
    let (next, decision) = memory_autoscale_step(&state, 10.0, 2048, 4096, now);
    assert_eq!(decision, Some(2560), "3 mẫu < 15% phải tăng 512 MiB");
    assert_eq!(next.cooldown_until, Some(now + AUTOSCALE_COOLDOWN));
    assert_eq!(next.low_streak, 0);

    let mut state = MemoryAutoscaleState::default();
    let mut now = start;
    for _ in 0..3 {
        let (next, decision) = memory_autoscale_step(&state, 5.0, 3584, 4096, now);
        state = next;
        now += AUTOSCALE_SAMPLE_INTERVAL;
        if now >= start + AUTOSCALE_SAMPLE_INTERVAL * 3 {
            assert_eq!(decision, Some(4096), "không vượt capacity");
        }
    }

    // Đã ở capacity: không còn quyết định đổi.
    let start = Instant::now();
    let mut state = MemoryAutoscaleState::default();
    let mut decision = None;
    for i in 0..3 {
        let (next, outcome) = memory_autoscale_step(
            &state,
            1.0,
            4096,
            4096,
            start + AUTOSCALE_SAMPLE_INTERVAL * i,
        );
        state = next;
        decision = outcome;
    }
    assert_eq!(decision, None);
}

#[test]
fn autoscale_ram_nguong_bien_cooldown_60s_va_khong_tu_giam() {
    let start = Instant::now();
    // Đúng 15% không phải mẫu thấp; chuỗi đứt khi có mẫu bình thường.
    let (state1, decision) =
        memory_autoscale_step(&MemoryAutoscaleState::default(), 14.0, 2048, 4096, start);
    assert_eq!(decision, None);
    let (state2, decision) =
        memory_autoscale_step(&state1, 14.0, 2048, 4096, start + AUTOSCALE_SAMPLE_INTERVAL);
    assert_eq!(decision, None);
    let (state3, decision) = memory_autoscale_step(
        &state2,
        15.0,
        2048,
        4096,
        start + AUTOSCALE_SAMPLE_INTERVAL * 2,
    );
    assert_eq!(decision, None);
    assert_eq!(state3.low_streak, 0);

    // Kích hoạt tại T.
    let mut state = MemoryAutoscaleState::default();
    let mut decision = None;
    for i in 0..3 {
        let (next, outcome) = memory_autoscale_step(
            &state,
            10.0,
            2048,
            4096,
            start + AUTOSCALE_SAMPLE_INTERVAL * i,
        );
        state = next;
        decision = outcome;
    }
    assert_eq!(decision, Some(2560));
    let trigger = start + AUTOSCALE_SAMPLE_INTERVAL * 2;
    // Trong 60 s cooldown: bỏ qua mẫu thấp, không tích luỹ chuỗi.
    for i in 1..=5 {
        let (next, outcome) = memory_autoscale_step(
            &state,
            10.0,
            2560,
            4096,
            trigger + AUTOSCALE_SAMPLE_INTERVAL * i,
        );
        assert_eq!(outcome, None, "còn trong cooldown tại {i}");
        assert_eq!(next.low_streak, 0);
        state = next;
    }
    let after = trigger + AUTOSCALE_COOLDOWN;
    let (next, outcome) = memory_autoscale_step(&state, 10.0, 2560, 4096, after);
    assert_eq!(outcome, None);
    let (next, outcome) =
        memory_autoscale_step(&next, 10.0, 2560, 4096, after + AUTOSCALE_SAMPLE_INTERVAL);
    assert_eq!(outcome, None);
    let (_, outcome) = memory_autoscale_step(
        &next,
        10.0,
        2560,
        4096,
        after + AUTOSCALE_SAMPLE_INTERVAL * 2,
    );
    assert_eq!(
        outcome,
        Some(3072),
        "hết cooldown và đủ 3 mẫu thì tăng tiếp"
    );

    // Nhiều RAM trống: KHÔNG tự giảm.
    let mut state = MemoryAutoscaleState::default();
    for i in 0..40 {
        let (next, outcome) = memory_autoscale_step(
            &state,
            99.0,
            3072,
            4096,
            start + AUTOSCALE_SAMPLE_INTERVAL * i,
        );
        assert_eq!(
            outcome, None,
            "kernel chưa hỗ trợ hotremove nên không tự giảm"
        );
        state = next;
    }
}
