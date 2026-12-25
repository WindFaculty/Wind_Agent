use super::super::import::sync_note;
use super::*;

#[test]
fn full_sync_after_n_execs_or_timeout() {
    let now = Instant::now();
    let cfg = SyncConfig {
        fast_path: true,
        full_every: 20,
        full_secs: 600,
    };
    let fresh = SyncState {
        host_rev: 3,
        execs: 0,
        last_full: now,
        force_full: false,
    };
    assert_eq!(
        decide_sync(&fresh, now, &cfg, false, false),
        SyncDecision::Fast
    );
    // Đủ N exec kể từ lần toàn phần gần nhất → Full.
    let aged = SyncState { execs: 20, ..fresh };
    assert_eq!(
        decide_sync(&aged, now, &cfg, false, false),
        SyncDecision::Full
    );
    // Quá thời hạn kể từ lần toàn phần gần nhất → Full.
    assert_eq!(
        decide_sync(&fresh, now + Duration::from_secs(601), &cfg, false, false),
        SyncDecision::Full
    );
    // Exec trước timeout/hủy/bị từ chối → Full.
    assert_eq!(
        decide_sync(&fresh, now, &cfg, true, false),
        SyncDecision::Full
    );
    // Còn xung đột manifest → Full.
    assert_eq!(
        decide_sync(&fresh, now, &cfg, false, true),
        SyncDecision::Full
    );
    // Tắt fast path qua cấu hình → luôn Full như trước.
    let off = SyncConfig {
        fast_path: false,
        ..cfg
    };
    assert_eq!(
        decide_sync(&fresh, now, &off, false, false),
        SyncDecision::Full
    );
}

#[test]
fn dirty_host_revision_pushes_before_exec() {
    let state = SyncState {
        host_rev: 7,
        execs: 1,
        last_full: Instant::now(),
        force_full: false,
    };
    assert!(
        !needs_push(&state, 7, SyncDecision::Fast),
        "host không đổi → không đẩy"
    );
    assert!(
        needs_push(&state, 8, SyncDecision::Fast),
        "revision lệch mốc đã khớp → phải đẩy trước exec"
    );
    assert!(
        needs_push(&state, 7, SyncDecision::Full),
        "quyết định toàn phần luôn đẩy"
    );
}

#[tokio::test]
async fn fast_path_skips_sync_when_guest_unchanged() {
    // Guest không đổi gì (scan complete rỗng): không changeset, không
    // ghi đè workspace dù work\ còn thay đổi chưa được liệt kê — đó là
    // việc của lần đồng bộ toàn phần kế tiếp.
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("ws");
    std::fs::create_dir(&ws).expect("mkdir");
    let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
    let paths = service.manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    std::fs::write(ws.join("a.txt"), "old").expect("write");
    service.manager.stage_manifest("s1", &ws).expect("stage");
    let workspace = TestFolder::open(&ws);
    std::fs::write(work.join("a.txt"), "guest-unlisted").expect("write guest");

    let decision = decide_sync(
        &SyncState {
            host_rev: workspace.revision().await,
            execs: 0,
            last_full: Instant::now(),
            force_full: false,
        },
        Instant::now(),
        &SyncConfig {
            fast_path: true,
            full_every: 20,
            full_secs: 600,
        },
        false,
        false,
    );
    assert_eq!(decision, SyncDecision::Fast);

    let empty = windagent_vm::manifest::GuestChanges {
        changed: Vec::new(),
        deleted: Vec::new(),
        complete: true,
    };
    let report = service
        .import_locked_paths("s1", &folder_of(&workspace), None, &empty)
        .await
        .expect("import paths");
    assert_eq!((report.copied, report.deleted), (0, 0));
    assert!(sync_note(&report).is_none(), "không đổi gì thì không note");
    assert_eq!(
        std::fs::read(ws.join("a.txt")).expect("read"),
        b"old",
        "đường nhanh không được nhập thay đổi không liệt kê"
    );
    assert!(workspace.commits().is_empty(), "không tạo changeset");
}

#[test]
fn sync_log_ring_giu_500_muc_moi_nhat_va_xoa_theo_phien() {
    let log = SyncLog::default();
    for i in 0..505u64 {
        log.push("s1", sample_sync_entry(i));
    }
    let all = log.entries("s1", SYNC_LOG_CAP);
    assert_eq!(all.len(), 500, "vòng đệm chỉ giữ 500 mục");
    assert_eq!(all[0].at_ms.get(), 504, "mục mới nhất đứng đầu");
    assert_eq!(all[499].at_ms.get(), 5, "mục cũ nhất còn lại");
    log.push("s2", sample_sync_entry(1));
    assert_eq!(log.entries("s2", 10).len(), 1);
    log.clear("s1");
    assert!(log.entries("s1", 10).is_empty());
    assert_eq!(log.entries("s2", 10).len(), 1);
}

#[tokio::test]
async fn sync_log_gioi_han_limit_va_cleanup_xoa_bo_dem() {
    let tmp = test_tmp("sync-log-cleanup");
    let service = VmService::new(VmRoot::new(tmp.clone()));
    let mut sync_tap = service.subscribe_sync();
    for i in 0..3u64 {
        service.record_sync(
            "s1",
            VmSyncDirection::HostToVm,
            VmSyncTrigger::TurnStart,
            i,
            0,
            Vec::new(),
            Duration::from_millis(3),
            None,
        );
    }
    let mut tapped = Vec::new();
    for _ in 0..3 {
        tapped.push(
            tokio::time::timeout(WAIT, sync_tap.recv())
                .await
                .expect("sync tap timeout")
                .expect("sync tap closed"),
        );
    }
    assert_eq!(tapped.len(), 3);
    assert!(
        tapped
            .iter()
            .all(|(session, entry)| session == "s1" && entry.files_changed.get() <= 2)
    );
    assert_eq!(service.sync_log("s1", 100).len(), 3);
    assert_eq!(service.sync_log("s1", 0).len(), 1, "limit kẹp dưới 1");
    assert_eq!(service.sync_log("s1", 2).len(), 2);
    assert_eq!(service.sync_log("s1", 1000).len(), 3);
    let newest = service.sync_log("s1", 10);
    assert_eq!(newest[0].files_changed.get(), 2);
    service.cleanup_session("s1").await;
    assert!(service.sync_log("s1", 10).is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn cac_diem_dong_bo_deu_ghi_nhat_ky_khong_can_whp() {
    let tmp = test_tmp("sync-points");
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    std::fs::write(ws.join("a.rs"), b"host-v1").expect("write ws");
    let workspace = TestFolder::open(&ws);
    let paths = root.session_paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    mirror_tree(&ws, &paths.work_dir(), true).expect("mirror");
    service.manager().stage_manifest("s1", &ws).expect("stage");
    std::thread::sleep(Duration::from_millis(10));

    // Không có saved-vm.json → mọi lần đẩy/đồng bộ guest đều lỗi nhưng
    // nhật ký vẫn phải ghi đủ mục với direction/trigger đúng.
    assert!(service.sync_before_exec("s1", &ws).await.is_err());
    assert!(service.sync_after_exec("s1").await.is_err());
    assert!(
        service
            .sync_host_to_vm("s1", &ws, VmSyncTrigger::TurnStart)
            .await
            .is_err()
    );
    assert!(
        service
            .sync_vm_to_work("s1", VmSyncTrigger::TurnEnd)
            .await
            .is_err()
    );
    assert!(
        service
            .import_from_work("s1", &folder_of(&workspace))
            .await
            .is_err()
    );
    assert!(service.export_to_work("s1").await.is_err());
    assert!(
        service
            .resolve_conflict("s1", &folder_of(&workspace), "a.rs", false)
            .await
            .expect("giữ bản host không cần VM")
    );
    let bad_path = service
        .resolve_conflict("s1", &folder_of(&workspace), "../evil", true)
        .await
        .expect_err("đường dẫn traversal phải bị từ chối");
    assert_eq!(bad_path.code, ErrorCode::InvalidParams);
    let no_vm_guest = service
        .resolve_conflict("no-vm", &folder_of(&workspace), "a.rs", true)
        .await
        .expect_err("phiên không có VM (keep guest)");
    assert_eq!(no_vm_guest.code, ErrorCode::NotFound);
    let no_vm_host = service
        .resolve_conflict("no-vm", &folder_of(&workspace), "a.rs", false)
        .await
        .expect_err("phiên không có VM (keep host)");
    assert_eq!(no_vm_host.code, ErrorCode::NotFound);

    let entries = service.sync_log("s1", 100);
    assert_eq!(entries.len(), 8, "{entries:?}");
    let has = |direction: VmSyncDirection, trigger: VmSyncTrigger, failed: bool| {
        entries.iter().any(|entry| {
            entry.direction == direction
                && entry.trigger == trigger
                && entry.error.is_some() == failed
        })
    };
    assert!(has(
        VmSyncDirection::HostToVm,
        VmSyncTrigger::TurnStart,
        true
    ));
    assert!(has(VmSyncDirection::VmToWork, VmSyncTrigger::TurnEnd, true));
    assert!(has(VmSyncDirection::HostToVm, VmSyncTrigger::Exec, true));
    assert!(has(VmSyncDirection::VmToWork, VmSyncTrigger::Exec, true));
    assert!(has(VmSyncDirection::Import, VmSyncTrigger::User, true));
    assert!(has(VmSyncDirection::Export, VmSyncTrigger::User, true));
    let resolved_ok = entries
        .iter()
        .find(|entry| entry.direction == VmSyncDirection::Resolve && entry.error.is_none())
        .expect("giải quyết giữ bản host phải ghi nhật ký thành công");
    assert_eq!(resolved_ok.trigger, VmSyncTrigger::User);
    assert_eq!(resolved_ok.files_changed.get(), 1);
    assert!(has(VmSyncDirection::Resolve, VmSyncTrigger::User, true));
    let _ = std::fs::remove_dir_all(&tmp);
}
