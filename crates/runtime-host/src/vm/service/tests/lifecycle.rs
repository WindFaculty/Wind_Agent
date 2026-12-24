use super::*;
use windagent_gateway::loopback::LoopbackRun;

#[tokio::test]
async fn lease_cu_duoc_thu_hoi_khi_thay_the_va_cleanup() {
    // M4: gắn lại phiên (lease mới) phải thu hồi token cũ; cleanup gỡ nốt
    // lease đang giữ. active_runs của loopback phản ánh đúng số token sống.
    use windagent_gateway::{
        Gateway, GatewayConfig, LoopbackGateway, MemoryCredentials, NoopUsageSink,
    };
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-lease-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("mkdir");
    let gateway = Arc::new(
        Gateway::new(
            GatewayConfig::new(
                tmp.join("models.user.json"),
                windagent_protocol::Profile::Dev,
            ),
            Arc::new(MemoryCredentials::new()),
            Arc::new(NoopUsageSink),
        )
        .expect("gateway"),
    );
    let loopback = LoopbackGateway::new(gateway);
    let service = VmService::new(VmRoot::new(tmp.join("vmroot")));
    let run = || LoopbackRun {
        session_id: windagent_protocol::v3::SessionId::from("s1"),
        turn_id: windagent_protocol::v3::TurnId::from("vm-gateway-s1"),
        model: windagent_protocol::v3::ModelRef::auto(),
        cancel: CancellationToken::new(),
    };
    let lease1 = loopback.acquire(run()).await.expect("lease 1");
    service.store_lease("s1", lease1).await;
    assert_eq!(loopback.active_runs(), 1);
    let lease2 = loopback.acquire(run()).await.expect("lease 2");
    service.store_lease("s1", lease2).await;
    assert_eq!(
        loopback.active_runs(),
        1,
        "lease cũ phải bị thu hồi khi thay"
    );
    service.cleanup_session("s1").await;
    assert_eq!(loopback.active_runs(), 0);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn probe_tien_trinh_khong_mo_phien_dieu_khien_khi_vm_dang_ban() {
    // Guest chỉ chạy một execution một lúc; mở phiên điều khiển thứ hai
    // có thể kết thúc lệnh đang chạy. Khóa VM đang bị giữ (exec/đồng bộ)
    // thì probe trả `None` ngay, không chạm tới VM.
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-probe-busy-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let service = VmService::new(VmRoot::new(tmp.join("data")));
    let sid = "g6probe1";
    let lock = service.vm_lock(sid).await;
    let guard = lock.lock().await;
    assert!(
        service.probe_processes(sid).await.expect("probe").is_none(),
        "đang giữ khóa VM thì không được probe"
    );
    drop(guard);
    // Rảnh: VM chưa từng chạy nên probe trả danh sách rỗng, không boot.
    assert_eq!(
        service.probe_processes(sid).await.expect("probe"),
        Some(Vec::new())
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn delete_session_vm_xoa_thu_muc_vm_khi_phien_bi_xoa() {
    // G6 rò rỉ VM: xóa phiên phải kill + gỡ thư mục máy ảo (gồm scratch)
    // và dọn map theo phiên. Không cần WHP: bản ghi vm.json giả, không có
    // saved-vm.json thì `kill` trong `delete` lỗi và bị bỏ qua, thư mục
    // vẫn bị gỡ.
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-session-delete-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let sid = "g6del1";
    let paths = root.session_paths(sid).expect("paths");
    paths.create_dirs().expect("mkdir");
    let record = windagent_vm::VmSessionRecord {
        session_id: sid.to_string(),
        spec: VmSpec::default(),
        network_desc: String::new(),
        shares: Vec::new(),
        share_specs: Vec::new(),
        scratch_resized: false,
    };
    std::fs::write(
        paths.vm_json(),
        serde_json::to_vec_pretty(&record).expect("serialize record"),
    )
    .expect("write vm.json");
    std::fs::write(paths.scratch_img(), b"fake-scratch").expect("write scratch");
    std::fs::write(paths.work_dir().join("a.txt"), b"x").expect("write work");
    assert!(
        service.manager().record(sid).expect("record").is_some(),
        "bản ghi giả phải được nhận diện trước khi xóa"
    );
    service
        .notices
        .lock()
        .await
        .insert(sid.to_string(), "notice".to_string());
    let _lock = service.vm_lock(sid).await;
    assert!(service.exec_locks.lock().await.contains_key(sid));

    service.delete_session_vm(sid).await;

    assert!(!paths.dir().exists(), "thư mục VM của phiên phải bị xóa");
    assert!(!service.notices.lock().await.contains_key(sid));
    assert!(!service.exec_locks.lock().await.contains_key(sid));
    // Không còn bản ghi: gọi lại là no-op, không lỗi.
    service.delete_session_vm(sid).await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn list_sessions_chi_giu_phien_co_ban_ghi_hoac_dang_gan_vm() {
    // Khung "Máy ảo": phiên có vm.json (đã boot ít nhất một lần) hoặc
    // đang gắn backend VM trong bộ nhớ được liệt kê, giữ thứ tự ứng
    // viên; phiên chạy trên host bị bỏ qua. Không cần WHP: không có
    // saved-vm.json nên trạng thái là NotCreated, không boot gì.
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-list-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let recorded = "g6list1";
    let paths = root.session_paths(recorded).expect("paths");
    paths.create_dirs().expect("mkdir");
    let record = windagent_vm::VmSessionRecord {
        session_id: recorded.to_string(),
        spec: VmSpec {
            root_workload: true,
            network: VmNetworkPreset::Offline,
            ..VmSpec::default()
        },
        network_desc: String::new(),
        shares: Vec::new(),
        share_specs: Vec::new(),
        scratch_resized: false,
    };
    std::fs::write(
        paths.vm_json(),
        serde_json::to_vec_pretty(&record).expect("serialize record"),
    )
    .expect("write vm.json");
    service
        .notices
        .lock()
        .await
        .insert(recorded.to_string(), "VM bị kill do vượt hạn".to_string());

    let listed = service
        .list_sessions(vec![
            ("g6host".to_string(), false),
            ("g6attached".to_string(), true),
            (recorded.to_string(), false),
        ])
        .await;

    let ids: Vec<&str> = listed.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids, ["g6attached", recorded]);
    assert_eq!(listed[0].state, VmState::NotCreated);
    assert_eq!(listed[1].state, VmState::NotCreated);
    assert!(listed[1].root, "spec trong vm.json phải được phản ánh");
    assert_eq!(listed[1].preset, VmNetworkPreset::Offline);
    assert_eq!(
        listed[1].message.as_deref(),
        Some("VM bị kill do vượt hạn"),
        "thông báo nghiệp vụ của phiên phải đi kèm"
    );
    assert!(
        service.list_sessions(Vec::new()).await.is_empty(),
        "không có ứng viên thì danh sách rỗng"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
