use super::*;

#[test]
fn store_download_kiem_sha256_va_xoa_tep_sai() {
    let tmp = std::env::temp_dir().join(format!(
        "windagent-guitpl-download-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let good_hash = sha256_hex(b"cua-driver-bytes");
    let path = store_download(&tmp, "asset.tgz", b"cua-driver-bytes", &good_hash)
        .expect("hash khớp phải ghi tệp");
    assert_eq!(std::fs::read(&path).expect("read"), b"cua-driver-bytes");
    assert!(!tmp.join("asset.tgz.tmp").exists());
    assert!(file_matches_sha256(&path, &good_hash));
    assert!(!file_matches_sha256(&path, "00"));

    let bad = store_download(&tmp, "asset.tgz", b"khac", &good_hash);
    let message = bad.expect_err("hash sai phải báo lỗi");
    assert!(message.contains("SHA256"), "{message}");
    assert!(message.contains("không khớp"), "{message}");
    assert!(!tmp.join("asset.tgz").exists(), "tệp sai phải bị xóa");
    assert!(!tmp.join("asset.tgz.tmp").exists(), "tệp tạm phải bị xóa");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn gui_template_chay_nen_chuyen_missing_building_ready_va_khong_build_dong_thoi() {
    let tmp = std::env::temp_dir().join(format!(
        "windagent-guitpl-service-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let root = VmRoot::new(tmp.join("data"));
    let (release, gate) = tokio::sync::oneshot::channel();
    let fake = Arc::new(FakeGuiTemplateOps::new());
    *fake.gate.lock().expect("gate poisoned") = Some(gate);
    let mut service = VmService::new(root.clone());
    service.gui_template_ops = fake.clone();
    let service = Arc::new(service);

    let initial = service.gui_template(false).await;
    assert_eq!(initial.state, GuiTemplateState::Missing);
    assert!(initial.version.is_none() && initial.path.is_none());

    let started = service.gui_template(true).await;
    assert!(matches!(started.state, GuiTemplateState::Building { .. }));
    for _ in 0..100 {
        if fake.downloads.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(fake.downloads.load(Ordering::SeqCst), 1);

    // Lần gọi build thứ hai khi đang build trả trạng thái hiện tại, không tải/build thêm.
    let again = service.gui_template(true).await;
    assert!(matches!(again.state, GuiTemplateState::Building { .. }));
    assert_eq!(fake.downloads.load(Ordering::SeqCst), 1);
    let _ = release.send(());
    let ready = wait_gui_template(&service, |state| *state == GuiTemplateState::Ready).await;
    assert_eq!(fake.builds.load(Ordering::SeqCst), 1);
    assert_eq!(ready.version.as_deref(), Some(TEMPLATE_VERSION));
    assert_eq!(ready.size_bytes, Some(13));
    assert!(ready.path.is_some());

    // Đã Ready thì build=true không chạy lại.
    let ready_again = service.gui_template(true).await;
    assert_eq!(ready_again.state, GuiTemplateState::Ready);
    assert_eq!(fake.builds.load(Ordering::SeqCst), 1);
    assert_eq!(fake.downloads.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn gui_template_build_loi_di_vao_trang_thai_failed_tieng_viet() {
    let tmp = std::env::temp_dir().join(format!(
        "windagent-guitpl-fail-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let root = VmRoot::new(tmp.join("data"));
    let fake = Arc::new(FakeGuiTemplateOps {
        fail: Some("thiếu thư viện X11 khi kiểm cua-driver".to_string()),
        ..FakeGuiTemplateOps::new()
    });
    let mut service = VmService::new(root);
    service.gui_template_ops = fake;
    let service = Arc::new(service);
    let started = service.gui_template(true).await;
    assert!(matches!(started.state, GuiTemplateState::Building { .. }));
    let failed = wait_gui_template(&service, |state| {
        matches!(state, GuiTemplateState::Failed { .. })
    })
    .await;
    assert_eq!(
        failed.message.as_deref(),
        Some("thiếu thư viện X11 khi kiểm cua-driver")
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn close_display_dong_relay_va_tra_lease_ve_agent() {
    let service = test_service("close-display");
    let screen_port = service
        .display()
        .bind_session("s1", None, true)
        .await
        .expect("bind");
    assert_ne!(screen_port, 0);
    service.display().open("s1").await.expect("open");
    service
        .display()
        .set_lease(
            "s1",
            windagent_vm_service::display::DisplayLeaseHolder::Human,
        )
        .await
        .expect("lease human");
    assert!(service.display().is_open("s1"));
    service.close_display("s1").await;
    assert!(!service.display().is_open("s1"));
    assert_eq!(
        service.display().lease("s1"),
        windagent_vm_service::display::DisplayLeaseHolder::Agent
    );
}

#[tokio::test]
async fn service_running_bao_loi_khi_phien_chua_co_may_ao() {
    let service = test_service("service-running-missing");
    let error = service
        .service_running("s1", "display")
        .await
        .expect_err("VM chưa tạo thì không có dịch vụ");
    assert!(
        error.message.contains("chưa chạy"),
        "thông điệp rõ tiếng Việt: {}",
        error.message
    );
}
