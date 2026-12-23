mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::{
    CheckpointFileStatus, CheckpointKind, CheckpointSettings, ErrorCode, SafeU64, SessionId,
    TurnId, WorkspaceId,
};
use windagent_runtime_host::base::log::HostLog;
use windagent_runtime_host::checkpoints::{CheckpointError, CheckpointManager};
use windagent_store::{AuditLog, ProfileRoot};
use windagent_workspace::WorkspaceRegistry;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn run_git(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new("git");
    cmd.arg("--no-pager")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output().expect("run git")
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn snapshot_git_dir(git_dir: &Path) -> BTreeMap<String, (u64, String)> {
    let mut out = BTreeMap::new();
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, String)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = fs::read(&path).unwrap_or_default();
                out.insert(rel, (bytes.len() as u64, sha256_bytes(&bytes)));
            }
        }
    }
    walk(git_dir, git_dir, &mut out);
    out
}

fn init_host_with_checkpoint_cap(host: &mut HostProcess) {
    let response = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "checkpoint-test", "version": "0.1.0" },
            "requested_capabilities": [
                "workspace", "fs", "session", "permission", "changeset",
                "models", "credentials", "usage", "settings", "agents", "blob",
                "checkpoint"
            ],
        }),
    );
    assert!(
        response.get("error").is_none(),
        "initialize failed: {response}"
    );
}

fn wait_for_checkpoint(host: &mut HostProcess, session: &str, turn: &str, kind: &str) -> String {
    let event = host
        .wait_for_session_update(session, Duration::from_secs(30), |update| {
            update["type"] == "checkpoint_created"
                && update["turn_id"] == turn
                && update["kind"] == kind
        })
        .expect("checkpoint_created");
    event["params"]["update"]["checkpoint_id"]
        .as_str()
        .expect("checkpoint id")
        .to_string()
}

fn make_manager(profile: &ProfileRoot) -> (Arc<CheckpointManager>, Arc<AuditLog>) {
    fs::create_dir_all(profile.logs_dir()).expect("logs dir");
    fs::create_dir_all(profile.audit_dir()).expect("audit dir");
    let audit = Arc::new(AuditLog::open(profile.clone()).expect("open audit"));
    let log = Arc::new(HostLog::new(profile.logs_dir()));
    let manager = Arc::new(CheckpointManager::new(
        profile.clone(),
        Arc::clone(&audit),
        log,
        CancellationToken::new(),
    ));
    (manager, audit)
}

fn stats_ms(samples: &[f64]) -> (f64, f64, f64) {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min = sorted[0];
    let median = sorted[sorted.len() / 2];
    let max = sorted[sorted.len() - 1];
    (min, median, max)
}

/// NFR-M3A-001 timing benchmark. Run alone on an idle machine:
/// `cargo test -p windagent-runtime-host --test checkpoints -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "performance test; run alone with --ignored"]
async fn capture_timing_windagent_and_16k_repo_meets_nfr_m3a_001() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile.clone(), Arc::clone(&audit));
    let settings = CheckpointSettings::default();

    // 1. This WindAgent repo (read-only snapshot capture; store lives in temp profile).
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root");
    let status_before = run_git(&repo_root, &["status", "--porcelain"]);
    let refs_before = run_git(&repo_root, &["show-ref"]);
    let repo_ws = registry.open(&repo_root).expect("open windagent repo");

    // Cold warmup capture.
    let sid = SessionId::from("s-timing");
    manager
        .capture(
            &repo_ws,
            &sid,
            &TurnId::from("t-cold"),
            CheckpointKind::TurnStart,
            1,
            &settings,
        )
        .await
        .expect("cold capture")
        .expect("captured");

    let mut windagent_ms = Vec::with_capacity(5);
    for i in 0..5 {
        let tid = TurnId::from(format!("t-warm-{i}"));
        let t0 = Instant::now();
        manager
            .capture(
                &repo_ws,
                &sid,
                &tid,
                CheckpointKind::TurnStart,
                (i + 2) as u64,
                &settings,
            )
            .await
            .expect("warm capture")
            .expect("captured");
        windagent_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let (wa_min, wa_med, wa_max) = stats_ms(&windagent_ms);
    eprintln!(
        "NFR-M3A-001 WindAgent repo warm (5 runs): raw={windagent_ms:.1?} min={wa_min:.1} ms median={wa_med:.1} ms max={wa_max:.1} ms"
    );
    assert!(
        wa_med <= 300.0,
        "WindAgent warm median {wa_med:.1} ms exceeds 300 ms NFR-M3A-001"
    );

    let status_after = run_git(&repo_root, &["status", "--porcelain"]);
    let refs_after = run_git(&repo_root, &["show-ref"]);
    assert_eq!(status_before.stdout, status_after.stdout);
    assert_eq!(refs_before.stdout, refs_after.stdout);

    // 2. Generated 16,075-file repo (matching POC-G5-002 opencode scale).
    let big_dir = tempfile::tempdir().expect("16k repo dir");
    for d in 0..100 {
        fs::create_dir_all(big_dir.path().join(format!("pkg_{d:03}"))).expect("mkdir");
    }
    for i in 0..16_075 {
        let dir = format!("pkg_{:03}", i % 100);
        let path = big_dir.path().join(dir).join(format!("file_{i:05}.ts"));
        fs::write(&path, format!("export const v{i} = {i};\n")).expect("write 16k file");
    }
    let big_ws = registry.open(big_dir.path()).expect("open 16k repo");
    manager
        .capture(
            &big_ws,
            &sid,
            &TurnId::from("big-cold"),
            CheckpointKind::TurnStart,
            1,
            &settings,
        )
        .await
        .expect("16k cold")
        .expect("captured");

    let mut big_ms = Vec::with_capacity(5);
    for i in 0..5 {
        let target = big_dir.path().join("pkg_000").join("file_00000.ts");
        fs::write(&target, format!("export const v0 = {i};\n")).expect("touch 1 file");
        let tid = TurnId::from(format!("big-warm-{i}"));
        let t0 = Instant::now();
        manager
            .capture(
                &big_ws,
                &sid,
                &tid,
                CheckpointKind::TurnStart,
                (i + 2) as u64,
                &settings,
            )
            .await
            .expect("16k warm")
            .expect("captured");
        big_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let (big_min, big_med, big_max) = stats_ms(&big_ms);
    eprintln!(
        "NFR-M3A-001 16k-file repo warm (5 runs): raw={big_ms:.1?} min={big_min:.1} ms median={big_med:.1} ms max={big_max:.1} ms"
    );
    assert!(
        big_med <= 1500.0,
        "16k repo warm median {big_med:.1} ms exceeds 1500 ms NFR-M3A-001"
    );
    let _ = audit.flush().await;
}

#[tokio::test]
async fn restore_whole_per_file_deleted_rescue_crlf_long_paths_and_cross_workspace_refusal() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile.clone(), Arc::clone(&audit));

    let ws_a_dir = tempfile::tempdir().expect("ws A");
    let ws_b_dir = tempfile::tempdir().expect("ws B");

    fs::write(ws_a_dir.path().join(".gitignore"), "*.log\nignored_dir/\n").expect("gitignore");
    fs::write(ws_a_dir.path().join("keep_crlf.txt"), b"line1\r\nline2\r\n").expect("crlf");
    fs::write(
        ws_a_dir.path().join("will_delete.txt"),
        b"bring me back\r\n",
    )
    .expect("del");
    fs::write(ws_a_dir.path().join("other.txt"), b"original other\n").expect("other");

    // Deep >280-char path using verbatim prefix on Windows.
    let ws_a = registry.open(ws_a_dir.path()).expect("open A");
    let ws_b = registry.open(ws_b_dir.path()).expect("open B");
    let long_rel = format!(
        "{}/{}/{}/deep_file.txt",
        "a".repeat(80),
        "b".repeat(80),
        "c".repeat(80)
    );
    let long_full = ws_a.root().join(long_rel.replace('/', "\\"));
    fs::create_dir_all(long_full.parent().expect("parent")).expect("mkdir long");
    fs::write(&long_full, b"deep-v1\r\n").expect("write long");

    let settings = CheckpointSettings {
        enabled: true,
        keep_turns: SafeU64::new(50),
        keep_rescues: SafeU64::new(20),
        max_untracked_bytes: SafeU64::new(64),
    };
    let sid = SessionId::from("ses-a");
    let tid = TurnId::from("turn-1");

    let cp_start = manager
        .capture(&ws_a, &sid, &tid, CheckpointKind::TurnStart, 2, &settings)
        .await
        .expect("cp start")
        .expect("some");

    // Mutate files, delete will_delete.txt, add sub/new.txt, add ignored.log and oversized huge.bin.
    fs::write(ws_a_dir.path().join("keep_crlf.txt"), b"changed\n").expect("edit crlf");
    fs::remove_file(ws_a_dir.path().join("will_delete.txt")).expect("remove");
    fs::write(ws_a_dir.path().join("other.txt"), b"edited other\n").expect("edit other");
    fs::write(&long_full, b"deep-v2\n").expect("edit long");
    fs::create_dir_all(ws_a_dir.path().join("sub/nested")).expect("mkdir sub");
    fs::write(ws_a_dir.path().join("sub/nested/new.txt"), b"new file\n").expect("new");
    fs::write(ws_a_dir.path().join("debug.log"), b"ignored log\n").expect("ignored");
    fs::write(ws_a_dir.path().join("huge.bin"), vec![b'X'; 128]).expect("huge");

    let cp_end = manager
        .capture(&ws_a, &sid, &tid, CheckpointKind::TurnEnd, 8, &settings)
        .await
        .expect("cp end")
        .expect("some");
    assert_eq!(cp_end.ignored_skipped, 1);
    assert_eq!(cp_end.skipped_files, vec!["huge.bin".to_string()]);

    // Invalid file path in restore must be refused with InvalidParams without creating rescue.
    let err = manager
        .restore_files(
            &ws_a,
            &cp_start.checkpoint_id,
            &sid,
            8,
            Some(&["nonexistent.txt".to_string()]),
            true,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect_err("invalid file path");
    assert!(matches!(
        err,
        CheckpointError::Code(windagent_protocol::v3::ErrorCode::InvalidParams)
    ));

    // Per-file restore: bring back `will_delete.txt` and remove `sub/nested/new.txt`, leaving `other.txt` edited.
    let per_file = manager
        .restore_files(
            &ws_a,
            &cp_start.checkpoint_id,
            &sid,
            8,
            Some(&[
                "will_delete.txt".to_string(),
                "sub/nested/new.txt".to_string(),
            ]),
            true,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("per-file restore");
    assert_eq!(
        fs::read(ws_a_dir.path().join("will_delete.txt")).expect("read restored deleted"),
        b"bring me back\r\n"
    );
    assert!(!ws_a_dir.path().join("sub/nested/new.txt").exists());
    assert!(
        !ws_a_dir.path().join("sub").exists(),
        "empty parent dirs pruned"
    );
    assert_eq!(
        fs::read(ws_a_dir.path().join("other.txt")).expect("other untouched"),
        b"edited other\n"
    );

    // Rescue checkpoint from per-file restore exists and undoes the per-file restore.
    let rescue_id = per_file.rescue.checkpoint_id.clone();
    assert_eq!(per_file.rescue.kind, CheckpointKind::Rescue);
    let _undo = manager
        .restore_files(
            &ws_a,
            &rescue_id,
            &sid,
            8,
            None,
            true,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("undo via rescue");
    assert!(!ws_a_dir.path().join("will_delete.txt").exists());
    assert!(ws_a_dir.path().join("sub/nested/new.txt").is_file());

    // Whole restore back to cp_start: CRLF + long path byte-identical, ignored + huge untouched.
    let whole = manager
        .restore_files(
            &ws_a,
            &cp_start.checkpoint_id,
            &sid,
            8,
            None,
            true,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("whole restore");
    assert_eq!(
        fs::read(ws_a_dir.path().join("keep_crlf.txt")).expect("crlf"),
        b"line1\r\nline2\r\n"
    );
    assert_eq!(
        fs::read(ws_a_dir.path().join("will_delete.txt")).expect("del back"),
        b"bring me back\r\n"
    );
    assert_eq!(
        fs::read(ws_a_dir.path().join("other.txt")).expect("other back"),
        b"original other\n"
    );
    assert_eq!(fs::read(&long_full).expect("long back"), b"deep-v1\r\n");
    assert!(!ws_a_dir.path().join("sub").exists());
    assert_eq!(
        fs::read(ws_a_dir.path().join("debug.log")).expect("ignored untouched"),
        b"ignored log\n"
    );
    assert_eq!(
        fs::read(ws_a_dir.path().join("huge.bin")).expect("oversized untouched"),
        vec![b'X'; 128]
    );

    // Rescue checkpoints exist in list.
    let listed = manager.list(ws_a.id(), None).await.expect("list");
    assert!(
        listed
            .iter()
            .any(|c| c.checkpoint_id == whole.rescue.checkpoint_id
                && c.kind == CheckpointKind::Rescue)
    );

    // Cross-workspace checkpoint id must be refused even if workspace B also has checkpoints.
    let _cp_b = manager
        .capture(
            &ws_b,
            &SessionId::from("ses-b"),
            &TurnId::from("t-b"),
            CheckpointKind::TurnStart,
            1,
            &settings,
        )
        .await
        .expect("cp b")
        .expect("some");
    let cross_restore = manager
        .restore_files(
            &ws_b,
            &cp_start.checkpoint_id,
            &SessionId::from("ses-b"),
            1,
            None,
            true,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect_err("cross-workspace restore must fail");
    assert!(matches!(
        cross_restore,
        CheckpointError::Code(windagent_protocol::v3::ErrorCode::NotFound)
    ));
    let cross_diff = manager
        .diff(
            &ws_b,
            &cp_start.checkpoint_id,
            None,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect_err("cross-workspace diff must fail");
    assert!(matches!(
        cross_diff,
        CheckpointError::Code(windagent_protocol::v3::ErrorCode::NotFound)
    ));
    let _ = audit.flush().await;
}

#[tokio::test]
async fn restore_streams_large_checkpoint_within_timeout() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile, audit);
    let ws_dir = tempfile::tempdir().expect("workspace dir");
    let workspace = registry.open(ws_dir.path()).expect("workspace");
    let sid = SessionId::from("s1");
    let tid = TurnId::from("t1");
    let settings = CheckpointSettings::default();
    let mut bytes = vec![b'x'; 64 * 1024];
    for i in 0..300_u32 {
        bytes[..4].copy_from_slice(&i.to_le_bytes());
        fs::write(ws_dir.path().join(format!("{i}.bin")), &bytes).expect("write blob");
    }
    let checkpoint = manager
        .capture(
            &workspace,
            &sid,
            &tid,
            CheckpointKind::TurnStart,
            2,
            &settings,
        )
        .await
        .expect("capture")
        .expect("checkpoint");
    for i in 0..300 {
        fs::remove_file(ws_dir.path().join(format!("{i}.bin"))).expect("remove blob");
    }
    let started = Instant::now();
    let restored = tokio::time::timeout(
        Duration::from_secs(30),
        manager.restore_files(
            &workspace,
            &checkpoint.checkpoint_id,
            &sid,
            3,
            None,
            true,
            settings.max_untracked_bytes.get(),
        ),
    )
    .await
    .expect("restore exceeded 30 seconds")
    .expect("restore");
    println!(
        "restored 300 files / 19660800 bytes in {} ms",
        started.elapsed().as_millis()
    );
    assert_eq!(restored.restored_paths.len(), 300);
    for i in 0..300_u32 {
        bytes[..4].copy_from_slice(&i.to_le_bytes());
        assert_eq!(
            fs::read(ws_dir.path().join(format!("{i}.bin"))).expect("read blob"),
            bytes
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn restore_skips_workspace_junction_without_touching_target() {
    use std::os::windows::process::CommandExt as _;

    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile, audit);
    let ws_dir = tempfile::tempdir().expect("workspace dir");
    let outside = tempfile::tempdir().expect("junction target");
    let workspace = registry.open(ws_dir.path()).expect("workspace");
    let linked = ws_dir.path().join("linked");
    fs::create_dir(&linked).expect("directory to checkpoint");
    fs::write(linked.join("create.txt"), b"old create").expect("create fixture");
    fs::write(linked.join("modify.txt"), b"old modify").expect("modify fixture");
    let sid = SessionId::from("s1");
    let tid = TurnId::from("t1");
    let settings = CheckpointSettings::default();
    let checkpoint = manager
        .capture(
            &workspace,
            &sid,
            &tid,
            CheckpointKind::TurnStart,
            2,
            &settings,
        )
        .await
        .expect("capture")
        .expect("checkpoint");
    fs::remove_file(linked.join("create.txt")).expect("remove fixture");
    fs::remove_file(linked.join("modify.txt")).expect("remove fixture");
    fs::remove_dir(&linked).expect("remove fixture directory");
    fs::write(outside.path().join("modify.txt"), b"outside modify").expect("outside fixture");
    fs::write(outside.path().join("delete.txt"), b"outside delete").expect("outside fixture");
    let junction = Command::new("cmd.exe")
        .args(["/D", "/C"])
        .raw_arg(format!("mklink /J linked \"{}\"", outside.path().display()))
        .current_dir(ws_dir.path())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .expect("mklink /J");
    assert!(junction.status.success(), "{junction:?}");
    let outcome = manager
        .restore_files(
            &workspace,
            &checkpoint.checkpoint_id,
            &sid,
            3,
            None,
            true,
            settings.max_untracked_bytes.get(),
        )
        .await;
    fs::remove_dir(linked).expect("remove junction");
    let outcome = outcome.expect("restore with junction");
    assert!(outcome.restored_paths.is_empty(), "{outcome:?}");
    for path in ["linked/create.txt", "linked/modify.txt"] {
        assert!(
            outcome
                .rescue
                .skipped_files
                .iter()
                .any(|skipped| skipped == path),
            "{outcome:?}"
        );
    }
    let listed = manager.list(workspace.id(), None).await.expect("list");
    let rescue = listed
        .iter()
        .find(|cp| cp.checkpoint_id == outcome.rescue.checkpoint_id)
        .expect("list rescue");
    assert!(rescue.ignored_skipped.get() >= 2);
    assert!(!outside.path().join("create.txt").exists());
    assert_eq!(
        fs::read(outside.path().join("modify.txt")).expect("outside modify"),
        b"outside modify"
    );
    assert_eq!(
        fs::read(outside.path().join("delete.txt")).expect("outside delete"),
        b"outside delete"
    );
}

#[tokio::test]
async fn store_rejects_invalid_workspace_ids() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, _) = make_manager(&profile);
    for id in ["a/b", r"a\b", "a..b", ".."] {
        assert!(
            matches!(
                manager.list(&WorkspaceId::from(id), None).await,
                Err(CheckpointError::Code(ErrorCode::InvalidParams))
            ),
            "{id}"
        );
    }
}

#[tokio::test]
async fn diff_baselines_per_kind() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile.clone(), Arc::clone(&audit));
    let ws_dir = tempfile::tempdir().expect("ws");
    fs::write(ws_dir.path().join("mod.txt"), "a\nb\n").expect("mod");
    fs::write(ws_dir.path().join("del.txt"), "gone\n").expect("del");
    let ws = registry.open(ws_dir.path()).expect("open");

    let settings = CheckpointSettings::default();
    let sid = SessionId::from("s1");
    let tid = TurnId::from("t1");

    let start = manager
        .capture(&ws, &sid, &tid, CheckpointKind::TurnStart, 2, &settings)
        .await
        .expect("start")
        .expect("some");

    fs::write(ws_dir.path().join("mod.txt"), "a\nb\nc\n").expect("edit mod");
    fs::remove_file(ws_dir.path().join("del.txt")).expect("remove del");
    fs::write(ws_dir.path().join("add.txt"), "new\n").expect("add");

    let end = manager
        .capture(&ws, &sid, &tid, CheckpointKind::TurnEnd, 8, &settings)
        .await
        .expect("end")
        .expect("some");
    assert_eq!(end.files_changed, 3);

    // 1. turn_end default baseline = paired turn_start.
    let end_diff = manager
        .diff(
            &ws,
            &end.checkpoint_id,
            None,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("diff end");
    assert_eq!(end_diff.len(), 3);
    let by_path: BTreeMap<_, _> = end_diff.into_iter().map(|f| (f.path.clone(), f)).collect();
    assert_eq!(by_path["add.txt"].status, CheckpointFileStatus::Added);
    assert_eq!(by_path["del.txt"].status, CheckpointFileStatus::Deleted);
    assert_eq!(by_path["mod.txt"].status, CheckpointFileStatus::Modified);
    assert_eq!(by_path["mod.txt"].added.get(), 1);
    assert_eq!(by_path["mod.txt"].removed.get(), 0);

    // Further working tree change after turn_end.
    fs::write(ws_dir.path().join("extra.txt"), "extra\n").expect("extra");

    // 2. turn_start default baseline = working_tree (what restoring turn_start changes).
    let start_diff = manager
        .diff(
            &ws,
            &start.checkpoint_id,
            None,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("diff start");
    let start_map: BTreeMap<_, _> = start_diff
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    assert_eq!(start_map["add.txt"].status, CheckpointFileStatus::Deleted);
    assert_eq!(start_map["extra.txt"].status, CheckpointFileStatus::Deleted);
    assert_eq!(start_map["del.txt"].status, CheckpointFileStatus::Added);
    assert_eq!(start_map["mod.txt"].status, CheckpointFileStatus::Modified);

    // 3. rescue default baseline = working_tree.
    let rescue = manager
        .capture(&ws, &sid, &tid, CheckpointKind::Rescue, 9, &settings)
        .await
        .expect("rescue")
        .expect("some");
    fs::write(ws_dir.path().join("after_rescue.txt"), "after\n").expect("after rescue");
    let rescue_diff = manager
        .diff(
            &ws,
            &rescue.checkpoint_id,
            None,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("diff rescue");
    assert_eq!(rescue_diff.len(), 1);
    assert_eq!(rescue_diff[0].path, "after_rescue.txt");
    assert_eq!(rescue_diff[0].status, CheckpointFileStatus::Deleted);

    // 4. Explicit against = another checkpoint_id and "working_tree".
    let explicit_cp = manager
        .diff(
            &ws,
            &start.checkpoint_id,
            Some(&end.checkpoint_id),
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("explicit cp");
    assert_eq!(explicit_cp.len(), 3);
    let explicit_wt = manager
        .diff(
            &ws,
            &end.checkpoint_id,
            Some("working_tree"),
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("explicit wt");
    let wt_paths: Vec<_> = explicit_wt.into_iter().map(|f| f.path).collect();
    assert_eq!(wt_paths, vec!["after_rescue.txt", "extra.txt"]);
    let _ = audit.flush().await;
}

#[tokio::test]
async fn retention_prunes_metadata_beyond_keep_turns_and_keep_rescues_and_runs_gc() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile.clone(), Arc::clone(&audit));
    let ws_dir = tempfile::tempdir().expect("ws");
    let ws = registry.open(ws_dir.path()).expect("open");

    let settings = CheckpointSettings {
        enabled: true,
        keep_turns: SafeU64::new(2),
        keep_rescues: SafeU64::new(1),
        max_untracked_bytes: SafeU64::new(2 * 1024 * 1024),
    };
    let sid = SessionId::from("s1");

    let mut unique_trees = Vec::new();
    for i in 1..=4 {
        let tid = TurnId::from(format!("t-{i}"));
        fs::write(ws_dir.path().join("f.txt"), format!("turn {i} start\n")).expect("write");
        let start = manager
            .capture(
                &ws,
                &sid,
                &tid,
                CheckpointKind::TurnStart,
                i * 10,
                &settings,
            )
            .await
            .expect("start")
            .expect("some");
        unique_trees.push(start.tree);

        fs::write(ws_dir.path().join("f.txt"), format!("turn {i} end\n")).expect("write");
        let _end = manager
            .capture(
                &ws,
                &sid,
                &tid,
                CheckpointKind::TurnEnd,
                i * 10 + 5,
                &settings,
            )
            .await
            .expect("end")
            .expect("some");
    }

    for r in 1..=3 {
        fs::write(ws_dir.path().join("f.txt"), format!("rescue {r}\n")).expect("write");
        let _res = manager
            .capture(
                &ws,
                &sid,
                &TurnId::from("t-4"),
                CheckpointKind::Rescue,
                100 + r,
                &settings,
            )
            .await
            .expect("rescue")
            .expect("some");
    }

    // Trigger retention at turn end (or explicit prune_and_gc_now for deterministic wait).
    let deleted = manager
        .prune_and_gc_now(ws.id(), 2, 1)
        .await
        .expect("prune");
    assert_eq!(deleted, 2, "2 older rescues should be pruned");

    let remaining = manager.list(ws.id(), None).await.expect("list");
    let turn_cps: Vec<_> = remaining
        .iter()
        .filter(|c| matches!(c.kind, CheckpointKind::TurnStart | CheckpointKind::TurnEnd))
        .collect();
    let rescue_cps: Vec<_> = remaining
        .iter()
        .filter(|c| c.kind == CheckpointKind::Rescue)
        .collect();
    assert_eq!(
        turn_cps.len(),
        4,
        "last 2 turns (start+end each) kept: {turn_cps:?}"
    );
    assert!(
        turn_cps
            .iter()
            .all(|c| c.turn_id.as_str() == "t-3" || c.turn_id.as_str() == "t-4")
    );
    assert_eq!(rescue_cps.len(), 1, "last 1 rescue kept: {rescue_cps:?}");

    // Verify expired tree object (turn 1 start) was pruned by `git gc --prune=now`,
    // while retained tree (turn 4 start) is still present.
    let store = manager.store_dir(ws.id()).expect("store path");
    let expired_check = run_git(
        &store,
        &[
            "--git-dir",
            &store.to_string_lossy(),
            "cat-file",
            "-e",
            &format!("{}^{{tree}}", unique_trees[0]),
        ],
    );
    assert!(
        !expired_check.status.success(),
        "expired tree {} should be pruned",
        unique_trees[0]
    );
    let kept_check = run_git(
        &store,
        &[
            "--git-dir",
            &store.to_string_lossy(),
            "cat-file",
            "-e",
            &format!("{}^{{tree}}", unique_trees[3]),
        ],
    );
    assert!(
        kept_check.status.success(),
        "retained tree {} must survive gc",
        unique_trees[3]
    );

    let packed = fs::read_to_string(store.join("packed-refs")).expect("packed refs after GC");
    assert!(
        packed.contains(&unique_trees[2]),
        "turn 3 should have a packed ref"
    );
    assert_eq!(
        manager
            .prune_and_gc_now(ws.id(), 1, 1)
            .await
            .expect("second prune"),
        2
    );
    let packed_tree = run_git(
        &store,
        &[
            "--git-dir",
            &store.to_string_lossy(),
            "cat-file",
            "-e",
            &unique_trees[2],
        ],
    );
    assert!(
        !packed_tree.status.success(),
        "the second GC must remove the packed turn 3 tree"
    );
    let _ = audit.flush().await;
}

#[tokio::test]
async fn user_git_repo_status_and_dot_git_remain_completely_untouched() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile.clone(), Arc::clone(&audit));

    let repo_dir = tempfile::tempdir().expect("user git repo");
    assert!(run_git(repo_dir.path(), &["init", "-q"]).status.success());
    assert!(
        run_git(
            repo_dir.path(),
            &["config", "user.email", "test@example.com"]
        )
        .status
        .success()
    );
    assert!(
        run_git(repo_dir.path(), &["config", "user.name", "Test User"])
            .status
            .success()
    );
    fs::write(repo_dir.path().join("tracked.txt"), "committed\n").expect("tracked");
    assert!(
        run_git(repo_dir.path(), &["add", "tracked.txt"])
            .status
            .success()
    );
    assert!(
        run_git(repo_dir.path(), &["commit", "-q", "-m", "init"])
            .status
            .success()
    );
    fs::write(repo_dir.path().join("dirty.txt"), "user dirty\n").expect("dirty");

    let status_before = run_git(
        repo_dir.path(),
        &["--no-optional-locks", "status", "--porcelain"],
    );
    let refs_before = run_git(repo_dir.path(), &["show-ref"]);
    let dot_git_before = snapshot_git_dir(&repo_dir.path().join(".git"));

    let ws = registry.open(repo_dir.path()).expect("open user git repo");
    let settings = CheckpointSettings::default();
    let sid = SessionId::from("s1");
    let tid = TurnId::from("t1");

    let start = manager
        .capture(&ws, &sid, &tid, CheckpointKind::TurnStart, 2, &settings)
        .await
        .expect("start")
        .expect("some");
    fs::write(repo_dir.path().join("tracked.txt"), "agent modified\n").expect("mod");
    fs::write(repo_dir.path().join("agent_added.txt"), "agent added\n").expect("add");
    let end = manager
        .capture(&ws, &sid, &tid, CheckpointKind::TurnEnd, 8, &settings)
        .await
        .expect("end")
        .expect("some");

    let _diff = manager
        .diff(
            &ws,
            &end.checkpoint_id,
            None,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("diff");
    let _restored = manager
        .restore_files(
            &ws,
            &start.checkpoint_id,
            &sid,
            8,
            None,
            true,
            settings.max_untracked_bytes.get(),
        )
        .await
        .expect("restore");

    let dot_git_after = snapshot_git_dir(&repo_dir.path().join(".git"));
    let status_after = run_git(
        repo_dir.path(),
        &["--no-optional-locks", "status", "--porcelain"],
    );
    let refs_after = run_git(repo_dir.path(), &["show-ref"]);

    assert_eq!(
        dot_git_before, dot_git_after,
        "user .git internals must never change"
    );
    assert_eq!(status_before.stdout, status_after.stdout);
    assert_eq!(refs_before.stdout, refs_after.stdout);
    let _ = audit.flush().await;
}

#[tokio::test]
async fn locked_file_returns_file_locked_and_missing_git_disables_gracefully() {
    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile = ProfileRoot::new(profile_dir.path());
    let (manager, audit) = make_manager(&profile);
    let registry = WorkspaceRegistry::with_audit(profile.clone(), Arc::clone(&audit));
    let ws_dir = tempfile::tempdir().expect("ws");
    fs::write(ws_dir.path().join("locked.txt"), "v1\n").expect("write");
    let ws = registry.open(ws_dir.path()).expect("open");
    let settings = CheckpointSettings::default();
    let sid = SessionId::from("s1");
    let tid = TurnId::from("t1");

    let start = manager
        .capture(&ws, &sid, &tid, CheckpointKind::TurnStart, 2, &settings)
        .await
        .expect("start")
        .expect("some");

    // Modify and lock `locked.txt` exclusively on Windows so rescue capture must read it.
    #[cfg(windows)]
    {
        use std::io::Write as _;
        use std::os::windows::fs::OpenOptionsExt as _;
        let mut lock_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(ws_dir.path().join("locked.txt"))
            .expect("open exclusive");
        lock_file.write_all(b"v2-modified\n").expect("write locked");
        lock_file.flush().expect("flush locked");

        let err = manager
            .restore_files(
                &ws,
                &start.checkpoint_id,
                &sid,
                2,
                None,
                true,
                settings.max_untracked_bytes.get(),
            )
            .await
            .expect_err("locked file must fail rescue capture");
        assert!(
            matches!(
                err,
                CheckpointError::Code(windagent_protocol::v3::ErrorCode::FileLocked { ref path })
                    if path == "locked.txt"
            ),
            "expected FileLocked for locked.txt, got {err:?}"
        );
        drop(lock_file);

        // Store is uncorrupted; unlocking lets restore succeed.
        manager
            .restore_files(
                &ws,
                &start.checkpoint_id,
                &sid,
                2,
                None,
                true,
                settings.max_untracked_bytes.get(),
            )
            .await
            .expect("restore succeeds after unlock");
    }

    // Missing git binary: silently returns Ok(None) and writes one audit record.
    let missing_manager = Arc::new(CheckpointManager::with_git_binary(
        profile.clone(),
        Arc::clone(&audit),
        Arc::new(HostLog::new(profile.logs_dir())),
        CancellationToken::new(),
        PathBuf::from("nonexistent-windagent-git-binary"),
    ));
    let res = missing_manager
        .capture(&ws, &sid, &tid, CheckpointKind::TurnStart, 2, &settings)
        .await;
    assert!(matches!(res, Err(CheckpointError::GitUnavailable)));
    let _ = audit.flush().await;
    let audit_content = fs::read_to_string(
        fs::read_dir(profile.audit_dir())
            .expect("read audit dir")
            .flatten()
            .next()
            .expect("audit file")
            .path(),
    )
    .expect("read audit");
    assert!(audit_content.contains("\"kind\":\"checkpoint\""));
    assert!(audit_content.contains("git_missing"));
}

#[test]
fn rpc_end_to_end_turn_capture_diff_and_multi_rewind() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("a.txt", "v0\n")]);
    let provider = MockProvider::start(vec![
        // Turn 1: read a.txt, pause for permission, overwrite a.txt -> v1, reply.
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "a.txt" }))]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "npm install --help" }),
        )]),
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "a.txt" }))]),
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "a.txt", "content": "v1\n" }),
        )]),
        MockStep::Text("turn 1 done".to_string()),
        // Turn 2: create b.txt -> b1, reply.
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "b.txt", "content": "b1\n" }),
        )]),
        MockStep::Text("turn 2 done".to_string()),
    ]);
    profile.write_catalog(&[("mock".to_string(), provider.port)]);

    let mut host = HostProcess::spawn(&profile);
    init_host_with_checkpoint_cap(&mut host);
    let cred_res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "test-key" }),
    );
    assert!(
        cred_res.get("error").is_none(),
        "set_test_credential: {cred_res}"
    );
    let ws_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&ws_id, "mock");

    // Turn 1
    let turn1 = host.prompt(&session_id, "write v1");
    let request = host
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "permission_requested"
        })
        .expect("permission before the first edit");
    let cp_t1_start = wait_for_checkpoint(&mut host, &session_id, &turn1, "turn_start");
    workspace.write("a.txt", "changed before first edit\n");
    let permission = &request["params"]["update"];
    host.try_request(
        "permission/respond",
        json!({
            "request_id": permission["request_id"],
            "approval_token": permission["approval_token"],
            "decision": "deny",
        }),
    )
    .expect("deny the command without executing it");
    let done1 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(done1["params"]["update"]["state"], "completed");
    assert_eq!(workspace.read("a.txt"), b"v1\n");

    // Turn 2
    let turn2 = host.prompt(&session_id, "write b1");
    let done2 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(done2["params"]["update"]["state"], "completed");
    assert_eq!(workspace.read("b.txt"), b"b1\n");
    wait_for_checkpoint(&mut host, &session_id, &turn2, "turn_end");

    // Verify CheckpointCreated notifications were emitted for Turn 1 and Turn 2.
    let cp_notifications: Vec<_> = host
        .session_updates(&session_id)
        .into_iter()
        .filter(|u| u["update"]["type"] == "checkpoint_created")
        .collect();
    assert_eq!(
        cp_notifications.len(),
        4,
        "expected 4 CheckpointCreated updates: {cp_notifications:?}"
    );

    // checkpoint/list returns 4 checkpoints (turn1 start/end, turn2 start/end).
    let list = host
        .try_request("checkpoint/list", json!({ "workspace_id": ws_id }))
        .expect("checkpoint/list");
    let cps = list["checkpoints"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), 4, "expected 4 checkpoints: {list}");
    let cp_t1_end = cps
        .iter()
        .find(|c| c["turn_id"] == turn1 && c["kind"] == "turn_end")
        .expect("t1 end")["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_string();
    let cp_t2_end = cps
        .iter()
        .find(|c| c["turn_id"] == turn2 && c["kind"] == "turn_end")
        .expect("t2 end")["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_string();

    // checkpoint/diff on turn2 end defaults to turn2 start -> shows b.txt added.
    let diff = host
        .try_request(
            "checkpoint/diff",
            json!({ "workspace_id": ws_id, "checkpoint_id": cp_t2_end }),
        )
        .expect("checkpoint/diff");
    assert_eq!(diff["files"].as_array().unwrap().len(), 1);
    assert_eq!(diff["files"][0]["path"], "b.txt");
    assert_eq!(diff["files"][0]["status"], "added");

    // checkpoint/restore scope=both back to turn1 end: b.txt deleted, conversation rewound.
    let restore1 = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws_id,
                "checkpoint_id": cp_t1_end,
                "scope": "both",
                "session_id": session_id,
            }),
        )
        .expect("checkpoint/restore");
    assert!(restore1["rescue_checkpoint_id"].as_str().is_some());
    assert!(restore1["cutoff_seq"].as_u64().is_some());
    assert!(!workspace.path().join("b.txt").exists());

    // Continue with Turn 3; verify Turn 2 is absent from model request history!
    provider.set_steps(vec![MockStep::Text("turn 3 done".to_string())]);
    let turn3 = host.prompt(&session_id, "after rewind");
    let done3 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(done3["params"]["update"]["state"], "completed");

    let req3 = provider.requests().last().cloned().expect("turn 3 request");
    let req3_str = req3.to_string();
    assert!(req3_str.contains("write v1"), "{req3_str}");
    assert!(req3_str.contains("after rewind"), "{req3_str}");
    assert!(
        !req3_str.contains("write b1") && !req3_str.contains("turn 2 done"),
        "rewound turn 2 leaked into turn 3 context: {req3_str}"
    );
    wait_for_checkpoint(&mut host, &session_id, &turn3, "turn_end");

    host.try_request(
        "checkpoint/restore",
        json!({
            "workspace_id": ws_id,
            "checkpoint_id": cp_t1_start,
            "scope": "files",
            "files": ["a.txt"],
        }),
    )
    .expect("restore the first turn start");
    assert_eq!(workspace.read("a.txt"), b"v0\n");

    for id in [
        "missing-workspace",
        "../unknown-workspace",
        r"..\unknown-workspace",
    ] {
        let err = host
            .try_request("checkpoint/list", json!({"workspace_id": id}))
            .expect_err("unregistered workspace");
        assert_eq!(err["data"]["code"], "not_found");
    }

    // A checkpoint from another workspace is not found.
    let ws2_dir = WorkspaceFixture::new(&[]);
    let ws2_id = host.open_workspace(ws2_dir.path());
    let err = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws2_id,
                "checkpoint_id": cp_t1_end,
                "scope": "both",
                "session_id": session_id,
            }),
        )
        .expect_err("checkpoint is missing from workspace 2");
    assert_eq!(err["data"]["code"], "not_found");

    // Once the checkpoint exists in workspace 2, a workspace 1 session is invalid.
    let session2 = host.new_session(&ws2_id, "mock");
    provider.set_steps(vec![MockStep::Text("workspace 2".to_string())]);
    let ws2_turn = host.prompt(&session2, "create a checkpoint here");
    host.wait_for_turn_completed(&session2, Duration::from_secs(30));
    let ws2_checkpoint = wait_for_checkpoint(&mut host, &session2, &ws2_turn, "turn_end");
    let err = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws2_id,
                "checkpoint_id": ws2_checkpoint,
                "scope": "both",
                "session_id": session_id,
            }),
        )
        .expect_err("session belongs to workspace 1");
    assert_eq!(err["data"]["code"], "invalid_params");

    // Validate `files` with scope=both is rejected with invalid_params.
    let err_files = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws_id,
                "checkpoint_id": cp_t1_end,
                "scope": "both",
                "session_id": session_id,
                "files": ["a.txt"],
            }),
        )
        .expect_err("files with scope=both must fail");
    assert_eq!(err_files["data"]["code"], "invalid_params");

    host.shutdown();
}
