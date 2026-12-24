use windagent_types::{ModelId, ProviderId};

use super::metadata::resolve_shared_vm;
use super::*;

#[test]
fn metadata_path_dat_canh_jsonl_va_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("sess-abc.jsonl");
    let meta_path = metadata_path_for(&log);
    assert_eq!(meta_path, dir.path().join("sess-abc.vm_proxy.json"));
    assert!(!has_proxy_metadata(&log));

    let meta = VmProxyMetadata {
        version: 1,
        session_id: "sess-abc".to_string(),
        vm_name: "default".to_string(),
        workspace_root: r"D:\repo".to_string(),
        model_ref: ModelRef {
            provider_id: ProviderId::from("openai"),
            model_id: ModelId::from("gpt-4.1"),
        },
        last_acked_seq: 42,
        exec_id: Some("exec-7".to_string()),
        pack_manifest: PackManifest::default(),
        closed: false,
        gui_enabled: false,
        worker: false,
    };
    save_proxy_metadata(&meta_path, &meta).expect("save");
    assert!(has_proxy_metadata(&log));
    let loaded = read_proxy_metadata(&log).expect("read").expect("some");
    assert_eq!(loaded.last_acked_seq, 42);
    assert_eq!(loaded.exec_id.as_deref(), Some("exec-7"));
    assert_eq!(loaded.vm_name, "default");
}

#[test]
fn dinh_tuyen_theo_loai_phien_proxy_metadata_hay_duong_cu() {
    assert_eq!(
        resolve_shared_vm(Some("agent-a"), Some("agent-b")),
        Some("agent-a".to_string()),
        "proxy đang nạp thắng metadata"
    );
    assert_eq!(
        resolve_shared_vm(None, Some("agent-b")),
        Some("agent-b".to_string()),
        "chỉ có metadata bền vẫn vào đường dùng chung"
    );
    assert_eq!(
        resolve_shared_vm(None, None),
        None,
        "không có gì → đường cũ"
    );
}

#[test]
fn changes_export_anh_xa_thanh_vm_file_change_da_sap_xep() {
    let entries = vec![
        GuestChangeEntry {
            rel: "src/b.txt".to_string(),
            kind: GuestChangeKind::Modified,
            sha256: None,
            size: SafeU64::new(12),
            mode: 0o644,
            content_omitted: false,
        },
        GuestChangeEntry {
            rel: "a.txt".to_string(),
            kind: GuestChangeKind::Added,
            sha256: None,
            size: SafeU64::new(3),
            mode: 0o644,
            content_omitted: false,
        },
        GuestChangeEntry {
            rel: "old.txt".to_string(),
            kind: GuestChangeKind::Deleted,
            sha256: None,
            size: SafeU64::new(0),
            mode: 0,
            content_omitted: true,
        },
    ];
    let files = entries_to_file_changes(&entries);
    assert_eq!(
        files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["a.txt", "old.txt", "src/b.txt"]
    );
    assert_eq!(files[0].change, VmFileChangeKind::Added);
    assert_eq!(files[0].guest_size.map(|v| v.get()), Some(3));
    assert_eq!(files[1].change, VmFileChangeKind::Deleted);
    assert_eq!(files[1].guest_size, None);
    assert_eq!(files[2].change, VmFileChangeKind::Modified);
}

#[test]
fn find_guest_runtime_bin_uu_tien_bien_moi_truong() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fake_bin = dir.path().join("windagent-guest-runtime");
    std::fs::write(&fake_bin, b"elf").expect("write");
    let root = VmRoot::new(dir.path().to_path_buf());
    // Kiểm tra đường dẫn `<data_root>/bin/windagent-guest-runtime` khi không đặt env.
    if std::env::var(GUEST_RUNTIME_BIN_ENV).is_err() {
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir");
        std::fs::write(bin_dir.join(GUEST_RUNTIME_BIN_NAME), b"elf").expect("write");
        let found = find_guest_runtime_binary(&root).expect("find");
        assert!(found.is_file());
    }
}
