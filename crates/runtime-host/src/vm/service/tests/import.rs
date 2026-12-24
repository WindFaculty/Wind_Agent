use super::*;

#[tokio::test]
async fn nhap_sau_exec_giu_khoa_va_ghi_nhan_xung_dot() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("ws");
    std::fs::create_dir(&ws).expect("mkdir");
    let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
    let paths = service.manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    for path in ["edit", "gone", "both"] {
        std::fs::write(ws.join(path), "old").expect("write");
    }
    service.manager.stage_manifest("s1", &ws).expect("stage");
    let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
    std::fs::write(ws.join("both"), "host").expect("write");
    for path in ["edit", "new", "both"] {
        std::fs::write(work.join(path), "guest").expect("write");
    }
    let request = ImportOrigin {
        turn_id: TurnId::from("t1"),
        tool_call_id: windagent_protocol::v3::ToolCallId::from("call-run_command"),
    };
    let lock = service.vm_lock("s1").await;
    let _guard = lock.lock().await;
    let report = tokio::time::timeout(
        Duration::from_secs(10),
        service.import_locked("s1", &workspace, Some(&request)),
    )
    .await
    .expect("không khóa hai lần")
    .expect("import");
    assert_eq!((report.copied, report.deleted), (2, 1));
    assert!(report.sync_note().expect("note").contains("both"));
    assert_eq!(service.manager.manifest_conflicts("s1"), ["both"]);
    assert_eq!(std::fs::read(ws.join("both")).expect("read"), b"host");
    assert_eq!(std::fs::read(ws.join("edit")).expect("read"), b"guest");
    assert!(ws.join("new").is_file() && !ws.join("gone").exists());
    let stored = workspace.changesets();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].changeset.tool_call_id.as_ref(),
        Some(&request.tool_call_id)
    );
    let next = service.manager.import_plan("s1", &ws).expect("plan");
    assert!(next.to_copy.is_empty() && next.to_delete.is_empty());
    assert_eq!(next.conflicts, ["both"]);
}

#[tokio::test]
async fn import_loi_dong_bo_neu_ro_buoc_va_duong_dan() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = open_test_workspace(tmp.path(), &tmp.path().join("profile"));
    let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
    let err = service
        .import_from_work("s1", &ws)
        .await
        .expect_err("thiếu VM");
    assert!(
        err.contains("sync_guest_to_work") && err.contains("saved-vm.json"),
        "{err}"
    );
}

#[tokio::test]
async fn import_bo_qua_hai_van_tep_build_va_chi_ghi_thay_doi_that() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("ws");
    let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
    let paths = manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    std::fs::create_dir_all(&ws).expect("mkdir");
    std::fs::write(ws.join("edit.txt"), b"old").expect("write");
    std::fs::write(ws.join("gone.txt"), b"old").expect("write");
    manager.stage_manifest("s1", &ws).expect("stage");
    let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
    let deps = work.join("packages/app/node_modules");
    std::fs::create_dir_all(&deps).expect("mkdir");
    for i in 0..20_000 {
        std::fs::write(deps.join(format!("{i}.js")), b"x").expect("write");
    }
    for dir in [
        "packages/app/target",
        "packages/.windagent-cache",
        ".git/objects",
    ] {
        std::fs::create_dir_all(work.join(dir)).expect("mkdir");
        std::fs::write(work.join(dir).join("ignored"), b"x").expect("write");
    }
    std::fs::write(work.join("edit.txt"), b"changed").expect("write");
    std::fs::write(work.join("new.txt"), b"new").expect("write");

    let start = std::time::Instant::now();
    let plan = manager.import_plan("s1", &ws).expect("plan");
    assert_eq!(plan.to_copy, ["edit.txt", "new.txt"]);
    assert_eq!(plan.to_delete, ["gone.txt"]);
    let built = build_import_draft(
        &workspace,
        SessionId::from("s1"),
        &work,
        &plan.to_copy,
        &plan.to_delete,
        plan.conflicts,
    )
    .expect("draft");
    assert_eq!(built.copied, plan.to_copy);
    assert_eq!(built.deleted, plan.to_delete);
    assert!(built.conflicts.is_empty(), "{:?}", built.conflicts);
    let changeset = built.draft.build().expect("changeset");
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
    assert_eq!(changeset.ops.len(), 3);
    workspace.commit(changeset).await.expect("commit");
    assert_eq!(
        std::fs::read(ws.join("edit.txt")).expect("read"),
        b"changed"
    );
    assert!(ws.join("new.txt").is_file() && !ws.join("gone.txt").exists());
}

#[tokio::test]
async fn import_tep_loi_thanh_xung_dot_van_ghi_tep_tot() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("ws");
    let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
    let paths = manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    std::fs::create_dir_all(&ws).expect("mkdir");
    std::fs::write(ws.join("large"), b"keep").expect("write");
    std::fs::write(ws.join("binary"), b"a\0b").expect("write");
    manager.stage_manifest("s1", &ws).expect("stage");
    let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
    std::fs::File::create(work.join("large"))
        .expect("create")
        .set_len(windagent_vm::manifest::IMPORT_MAX_FILE_BYTES + 1)
        .expect("size");
    std::fs::write(work.join("good"), b"ok").expect("write");
    std::fs::write(work.join("has-nul.bin"), b"a\0b").expect("write");
    std::fs::write(work.join("raw"), [0xff]).expect("write");
    std::fs::create_dir_all(work.join("new")).expect("mkdir");
    std::fs::write(work.join("new/file"), b"x").expect("write");
    for cache in ["src/pkg.egg-info", ".pytest_cache/v", "src/__pycache__"] {
        std::fs::create_dir_all(work.join(cache)).expect("mkdir");
        std::fs::write(work.join(cache).join("f"), b"c").expect("write");
    }
    let plan = manager.import_plan("s1", &ws).expect("plan");
    assert_eq!(plan.conflicts, ["large"]);
    assert!(
        !plan
            .to_copy
            .iter()
            .any(|p| p.contains("cache") || p.contains("egg-info")),
        "{:?}",
        plan.to_copy
    );
    assert!(plan.conflict_reasons["large"].contains("16 MiB"));
    let built = build_import_draft(
        &workspace,
        SessionId::from("s1"),
        &work,
        &plan.to_copy,
        &plan.to_delete,
        plan.conflicts,
    )
    .expect("draft");
    assert_eq!(built.copied, ["good", "new/file"]);
    assert!(built.deleted.is_empty());
    for path in ["binary", "has-nul.bin", "raw"] {
        assert!(
            built.conflicts.iter().any(|c| c == path),
            "{path}: {:?}",
            built.conflicts
        );
        assert!(built.reasons[path].contains("build_draft"));
    }
    workspace
        .commit(built.draft.build().expect("changeset"))
        .await
        .expect("commit");
    assert_eq!(std::fs::read(ws.join("good")).expect("read"), b"ok");
    assert_eq!(std::fs::read(ws.join("new/file")).expect("read"), b"x");
    assert_eq!(std::fs::read(ws.join("large")).expect("read"), b"keep");
    assert!(ws.join("binary").is_file());
}

#[cfg(windows)]
#[tokio::test]
async fn import_duong_dan_dai_va_khong_xoa_tep_bi_khoa() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().expect("tmp");
    let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
    let paths = manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    let ws = tmp.path().join("ws");
    let rel = format!("{}long.txt", "abcdefghij/".repeat(26));
    assert!(work.join(&rel).as_os_str().len() > 260);
    for dir in [&ws, &work] {
        std::fs::create_dir_all(dir.join(&rel).parent().expect("parent")).expect("mkdir");
        std::fs::write(dir.join("locked"), b"keep").expect("write");
    }
    manager.stage_manifest("s1", &ws).expect("stage");
    let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
    let _lock = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .share_mode(0)
        .open(work.join("locked"))
        .expect("lock");
    std::fs::write(work.join(&rel), b"ok").expect("write");
    let plan = manager.import_plan("s1", &ws).expect("plan");
    assert_eq!(plan.conflicts, ["locked"]);
    assert!(!plan.conflict_reasons["locked"].is_empty());
    assert!(plan.to_delete.is_empty());
    let built = build_import_draft(
        &workspace,
        SessionId::from("s1"),
        &work,
        &plan.to_copy,
        &plan.to_delete,
        plan.conflicts,
    )
    .expect("draft");
    assert_eq!(built.copied, std::slice::from_ref(&rel));
    workspace
        .commit(built.draft.build().expect("changeset"))
        .await
        .expect("commit");
    assert_eq!(std::fs::read(ws.join(rel)).expect("read"), b"ok");
    assert!(ws.join("locked").is_file());
}

#[test]
fn mirror_va_import_khong_theo_symlink_o_muc_co_ban() {
    let tmp = std::env::temp_dir().join(format!("windagent-vm-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let ws = tmp.join("ws");
    let work = tmp.join("work");
    std::fs::create_dir_all(ws.join("src")).expect("mkdir");
    std::fs::create_dir_all(ws.join("target")).expect("mkdir");
    std::fs::write(ws.join("src/a.rs"), b"one").expect("write");
    std::fs::write(ws.join("target/junk"), b"x").expect("write");
    let (files, _) = mirror_tree(&ws, &work, false).expect("mirror");
    assert_eq!(files, 1);
    assert!(work.join("src/a.rs").is_file());
    assert!(!work.join("target").exists());
    // safe_relative_path chặn traversal và thư mục cấm.
    assert!(!safe_relative_path("../evil"));
    assert!(!safe_relative_path(".git/config"));
    assert!(!safe_relative_path("target/x"));
    assert!(safe_relative_path("src/a.rs"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn import_locked_paths_imports_only_scanned_paths() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ws = tmp.path().join("ws");
    std::fs::create_dir(&ws).expect("mkdir");
    let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
    let paths = service.manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    for name in ["listed.txt", "unlisted.txt"] {
        std::fs::write(ws.join(name), "old").expect("write");
        std::fs::write(work.join(name), "old").expect("write work");
    }
    service.manager.stage_manifest("s1", &ws).expect("stage");
    let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
    std::fs::write(work.join("listed.txt"), "guest-listed").expect("write guest");
    std::fs::write(work.join("unlisted.txt"), "guest-unlisted").expect("write guest");

    let changes = windagent_vm::manifest::GuestChanges {
        changed: vec!["listed.txt".to_string()],
        deleted: Vec::new(),
        complete: true,
    };
    let report = service
        .import_locked_paths("s1", &workspace, None, &changes)
        .await
        .expect("import paths");
    assert_eq!((report.copied, report.deleted), (1, 0));
    assert_eq!(
        std::fs::read(ws.join("listed.txt")).expect("read"),
        b"guest-listed"
    );
    assert_eq!(
        std::fs::read(ws.join("unlisted.txt")).expect("read"),
        b"old",
        "tệp guest đổi nhưng không được scan liệt kê thì chưa nhập"
    );
}

#[tokio::test]
async fn import_tao_changeset_khong_chay_git_tren_work() {
    // M1 + C1: import tạo ChangeSet qua Workspace::commit (review/undo
    // được), .git/config độc hại trong work\ không bao giờ được thực thi.
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let ws = tmp.join("ws");
    let manager = VmManager::new(VmRoot::new(tmp.clone()));
    let paths = manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    std::fs::create_dir_all(ws.join("src")).expect("mkdir");
    std::fs::write(ws.join("src/a.rs"), b"v1").expect("write");
    let workspace = open_test_workspace(&ws, &tmp.join("profile"));
    mirror_tree(&ws, &work, true).expect("mirror");
    manager.stage_manifest("s1", &ws).expect("stage");

    std::thread::sleep(std::time::Duration::from_millis(5));
    std::fs::write(work.join("src/a.rs"), b"v2-guest").expect("write");
    let marker = tmp.join("pwned");
    std::fs::create_dir_all(work.join(".git")).expect("mkdir");
    std::fs::write(
        work.join(".git/config"),
        format!("[core]\n\tfsmonitor = touch {}\n", marker.display()),
    )
    .expect("write evil config");

    let plan = manager.import_plan("s1", &ws).expect("plan");
    let built = build_import_draft(
        &workspace,
        windagent_protocol::v3::SessionId::from("s1"),
        &work,
        &plan.to_copy,
        &plan.to_delete,
        plan.conflicts.clone(),
    )
    .expect("build draft");
    assert_eq!(built.copied, vec!["src/a.rs".to_string()]);
    assert!(built.conflicts.is_empty(), "{:?}", built.conflicts);
    let changeset = built.draft.build().expect("changeset");
    let committed = workspace.commit(changeset).await.expect("commit");
    assert!(
        workspace.changeset(&committed.id).is_some(),
        "changeset nhập phải xem lại/hoàn tác được"
    );
    assert!(
        !marker.exists(),
        "host đã thực thi lệnh từ .git/config của guest"
    );
    assert_eq!(
        std::fs::read(ws.join("src/a.rs")).expect("read"),
        b"v2-guest"
    );
    manager
        .mark_imported("s1", &built.copied, &built.deleted)
        .expect("mark imported");
    let plan2 = manager.import_plan("s1", &ws).expect("plan 2");
    assert!(plan2.to_copy.is_empty() && plan2.to_delete.is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn import_ba_chieu_khong_de_len_thay_doi_host() {
    // R2-1 qua draft: (a) host+guest cùng sửa khác nhau → xung đột, giữ bản
    // host; (b) guest xóa, host đã sửa → xung đột, không xóa bản host.
    // Draft không có op nào cho hai đường này.
    let tmp = std::env::temp_dir().join(format!(
        "windagent-vm-import3-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let ws = tmp.join("ws");
    let manager = VmManager::new(VmRoot::new(tmp.clone()));
    let paths = manager.paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    std::fs::create_dir_all(&ws).expect("mkdir");
    std::fs::write(ws.join("both.rs"), b"v1").expect("write");
    std::fs::write(ws.join("gone.rs"), b"v1").expect("write");
    let workspace = open_test_workspace(&ws, &tmp.join("profile"));
    mirror_tree(&ws, &work, true).expect("mirror");
    manager.stage_manifest("s1", &ws).expect("stage");

    std::thread::sleep(std::time::Duration::from_millis(5));
    std::fs::write(ws.join("both.rs"), b"host").expect("write");
    std::fs::write(work.join("both.rs"), b"guest").expect("write");
    std::fs::remove_file(work.join("gone.rs")).expect("guest xóa");
    std::fs::write(ws.join("gone.rs"), b"host-edited").expect("write");

    let plan = manager.import_plan("s1", &ws).expect("plan");
    let built = build_import_draft(
        &workspace,
        windagent_protocol::v3::SessionId::from("s1"),
        &work,
        &plan.to_copy,
        &plan.to_delete,
        plan.conflicts.clone(),
    )
    .expect("build draft");
    assert!(built.copied.is_empty() && built.deleted.is_empty());
    assert_eq!(
        built.conflicts,
        vec!["both.rs".to_string(), "gone.rs".to_string()]
    );
    assert_eq!(std::fs::read(ws.join("both.rs")).expect("read"), b"host");
    assert_eq!(
        std::fs::read(ws.join("gone.rs")).expect("read"),
        b"host-edited"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn changes_preview_them_sua_xoa_va_xung_dot_khong_ghi_dia() {
    let tmp = test_tmp("changes-preview");
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    for (name, text) in [
        ("keep.rs", "keep"),
        ("mod.rs", "v1"),
        ("del.rs", "v1"),
        ("conflict.rs", "v1"),
    ] {
        std::fs::write(ws.join(name), text).expect("write ws");
    }
    let workspace = open_test_workspace(&ws, &tmp.join("profile"));
    let paths = root.session_paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();
    mirror_tree(&ws, &work, true).expect("mirror");
    service.manager().stage_manifest("s1", &ws).expect("stage");
    std::thread::sleep(Duration::from_millis(10));

    std::fs::write(work.join("mod.rs"), b"v2-guest").expect("sửa guest");
    std::fs::write(work.join("added.rs"), b"new-guest").expect("thêm guest");
    std::fs::remove_file(work.join("del.rs")).expect("xóa guest");
    std::fs::write(ws.join("conflict.rs"), b"host-edit").expect("sửa host");
    std::fs::write(work.join("conflict.rs"), b"guest-edit").expect("sửa guest");

    let files = service
        .changes_preview("s1", &workspace)
        .await
        .expect("preview");
    let names: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        names,
        ["added.rs", "conflict.rs", "del.rs", "mod.rs"],
        "phải sắp theo đường dẫn"
    );
    let get = |name: &str| {
        files
            .iter()
            .find(|file| file.path == name)
            .unwrap_or_else(|| panic!("thiếu {name}"))
    };
    let added = get("added.rs");
    assert_eq!(added.change, VmFileChangeKind::Added);
    assert!(!added.conflict);
    assert_eq!(added.guest_size.map(SafeU64::get), Some(9));
    let modified = get("mod.rs");
    assert_eq!(modified.change, VmFileChangeKind::Modified);
    assert!(!modified.conflict);
    assert_eq!(modified.guest_size.map(SafeU64::get), Some(8));
    let deleted = get("del.rs");
    assert_eq!(deleted.change, VmFileChangeKind::Deleted);
    assert!(!deleted.conflict);
    assert_eq!(deleted.guest_size, None);
    let conflict = get("conflict.rs");
    assert!(conflict.conflict);
    assert_eq!(conflict.change, VmFileChangeKind::Modified);
    assert_eq!(conflict.guest_size.map(SafeU64::get), Some(10));

    // Chạy khô: workspace thật không bị đổi.
    assert_eq!(
        std::fs::read(ws.join("conflict.rs")).expect("read"),
        b"host-edit"
    );
    assert_eq!(std::fs::read(ws.join("mod.rs")).expect("read"), b"v1");
    assert!(ws.join("del.rs").is_file());
    assert!(!ws.join("added.rs").exists());

    let empty = service
        .changes_preview("khong-co-vm", &workspace)
        .await
        .expect("phiên chưa có VM phải rỗng");
    assert!(empty.is_empty());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn diff_khong_di_qua_junction_o_thu_muc_trung_gian() {
    // `work\` do guest kiểm soát: một junction ở thư mục trung gian không
    // được dẫn `vm/diff` ra đọc tệp ngoài gốc.
    let tmp = test_tmp("diff-junction");
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    let paths = root.session_paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let outside = tmp.join("outside");
    std::fs::create_dir_all(&outside).expect("outside dir");
    std::fs::write(outside.join("secret.txt"), "secret").expect("outside file");
    let link = paths.work_dir().join("sub");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("cmd")
            .creation_flags(0x0800_0000)
            .args([
                "/d",
                "/s",
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .status()
            .expect("run mklink");
        assert!(status.success(), "mklink /J must succeed on Windows");
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(&outside, &link).expect("symlink");
    let result = service
        .diff_files("s1", &ws, "sub/secret.txt")
        .await
        .expect("diff");
    assert!(
        result.guest_text.is_none(),
        "không được đọc tệp qua junction: {:?}",
        result.guest_text
    );
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn diff_tu_choi_duong_dan_xau_va_cat_nhi_phan_qua_lon_thieu_phia() {
    let tmp = test_tmp("diff");
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    let paths = root.session_paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let work = paths.work_dir();

    std::fs::write(ws.join("normal.txt"), "host\n").expect("write");
    std::fs::write(work.join("normal.txt"), "guest\n").expect("write");
    std::fs::write(ws.join("only-host.txt"), "host-only").expect("write");
    std::fs::write(work.join("only-work.txt"), "guest-only").expect("write");
    std::fs::write(ws.join("nul.txt"), b"a\0b").expect("write");
    std::fs::write(work.join("nul.txt"), b"a\0b").expect("write");
    std::fs::write(work.join("raw.bin"), [0xffu8, 0xfe]).expect("write");
    std::fs::write(ws.join("big.txt"), b"small").expect("write");
    std::fs::write(work.join("big.txt"), vec![b'a'; 1024 * 1024 + 1]).expect("write big");

    for bad in [
        "../evil",
        "a/../b",
        ".git/config",
        "/etc/passwd",
        "C:/windows/win.ini",
        "a//b",
        "a/./b",
        "target/x",
        ".GIT/config",
        "sub/.git/config",
        "Node_Modules/x",
        "",
    ] {
        assert!(
            matches!(
                service.diff_files("s1", &ws, bad).await,
                Err(ErrorCode::InvalidParams)
            ),
            "phải từ chối đường dẫn: {bad:?}"
        );
    }

    let normal = service
        .diff_files("s1", &ws, "normal.txt")
        .await
        .expect("diff");
    assert_eq!(normal.host_text.as_deref(), Some("host\n"));
    assert_eq!(normal.guest_text.as_deref(), Some("guest\n"));
    assert!(!normal.binary && !normal.too_large);

    let host_only = service
        .diff_files("s1", &ws, "only-host.txt")
        .await
        .expect("diff");
    assert_eq!(host_only.host_text.as_deref(), Some("host-only"));
    assert_eq!(host_only.guest_text, None);
    let guest_only = service
        .diff_files("s1", &ws, "only-work.txt")
        .await
        .expect("diff");
    assert_eq!(guest_only.host_text, None);
    assert_eq!(guest_only.guest_text.as_deref(), Some("guest-only"));

    let nul = service
        .diff_files("s1", &ws, "nul.txt")
        .await
        .expect("diff");
    assert!(nul.binary);
    assert!(!nul.too_large);
    assert!(nul.host_text.is_none() && nul.guest_text.is_none());
    let raw = service
        .diff_files("s1", &ws, "raw.bin")
        .await
        .expect("diff");
    assert!(raw.binary);
    assert!(raw.host_text.is_none() && raw.guest_text.is_none());

    let big = service
        .diff_files("s1", &ws, "big.txt")
        .await
        .expect("diff");
    assert!(big.too_large);
    assert!(!big.binary);
    assert!(big.host_text.is_none() && big.guest_text.is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn import_va_export_khi_khoa_vm_bi_giu_khong_cham_guest() {
    let tmp = test_tmp("import-lock");
    let root = VmRoot::new(tmp.join("data"));
    let service = VmService::new(root.clone());
    let ws = tmp.join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");
    std::fs::write(ws.join("a.rs"), b"v1").expect("write ws");
    let workspace = open_test_workspace(&ws, &tmp.join("profile"));
    let paths = root.session_paths("s1").expect("paths");
    paths.create_dirs().expect("mkdir");
    let (_id, mut rx, _guard) = register_fake(&service, "s1", "s1", "sleep 30", 1);
    let lock = service.vm_lock("s1").await;
    let vm_guard = lock.lock().await;
    let import_error = service
        .import_from_work_waiting("s1", &workspace, Duration::from_millis(50))
        .await
        .expect_err("khóa VM đang bị giữ thì import phải báo bận");
    assert!(
        import_error.contains("máy ảo đang chạy lệnh"),
        "thông báo rõ tiếng Việt: {import_error}"
    );
    let export_error = service
        .export_to_work_waiting("s1", Duration::from_millis(50))
        .await
        .expect_err("khóa VM đang bị giữ thì export phải báo bận");
    assert!(
        export_error.to_string().contains("máy ảo đang chạy lệnh"),
        "thông báo rõ tiếng Việt: {export_error}"
    );
    assert!(
        rx.try_recv().is_err(),
        "không được gửi yêu cầu nào vào exec đang chạy"
    );
    drop(vm_guard);
    let _ = std::fs::remove_dir_all(&tmp);
}
