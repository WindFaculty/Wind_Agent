use super::cleanup::{
    cleanup_finished_script, cleanup_selected_sessions_script, parse_df_bytes, parse_du_bytes,
};
use super::*;

#[test]
fn ten_may_ao_mac_dinh_la_default() {
    assert_eq!(AgentVmService::resolve_name(None), "default");
    assert_eq!(AgentVmService::resolve_name(Some("  ")), "default");
    assert_eq!(AgentVmService::resolve_name(Some("g7test-1")), "g7test-1");
}

#[test]
fn cap_man_hinh_n_khong_trung_va_ben_qua_khoi_dong_lai() {
    let dir = std::env::temp_dir().join(format!("wa-agent-vm-display-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = VmRoot::with_runtime_root(dir.join("data"), dir.join("runtime"));
    let service = AgentVmService::new(root.clone());
    assert_eq!(service.ensure_display("default", "sess-a").expect("a"), 1);
    assert_eq!(service.ensure_display("default", "sess-b").expect("b"), 2);
    assert_eq!(
        service
            .ensure_display("default", "sess-a")
            .expect("a again"),
        1,
        "cùng phiên giữ đúng màn hình :N"
    );
    drop(service);
    let restarted = AgentVmService::new(root);
    assert_eq!(restarted.ensure_display("default", "sess-a").expect("a"), 1);
    assert_eq!(restarted.ensure_display("default", "sess-c").expect("c"), 3);
    assert_eq!(restarted.ensure_display("default", "sess-b").expect("b"), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn script_gui_dung_chung_dung_man_hinh_va_thu_muc_rieng_cua_phien() {
    let script = windagent_vm::gui_session::gui_service_script_shared(
        "sess-a",
        ":5",
        windagent_vm::gui_session::GUI_SESSION_WIDTH,
        windagent_vm::gui_session::GUI_SESSION_HEIGHT,
    );
    for expected in [
        "export DISPLAY=:5",
        "export XDG_RUNTIME_DIR=/agents/sess-a/run",
        "export DBUS_SESSION_BUS_ADDRESS=unix:path=/agents/sess-a/run/bus",
        "/agents/sess-a/run/cua-driver.sock",
        "Xvfb :5 -screen 0",
        "install_shared_gui",
    ] {
        assert!(
            script.contains(expected),
            "script thiếu {expected}: {script}"
        );
    }
    assert!(!script.contains("DISPLAY=:1\n"), "{script}");
}

#[test]
fn spec_tu_host_settings_dung_mac_dinh_g7() {
    let root = VmRoot::new(std::env::temp_dir().join("wa-agent-vm-spec"));
    let service = AgentVmService::from_settings(&root, None);
    let spec = service.configured_spec();
    assert_eq!(spec.processors, 2);
    assert_eq!(spec.memory_mib, 4096);
    assert_eq!(spec.disk_gib, 32);
    assert_eq!(spec.disk_bytes(), 32 * 1024 * 1024 * 1024);
    let configured = AgentVmService::from_settings(
        &root,
        Some(&AgentVmSettings {
            processors: windagent_protocol::v3::SafeU64::new(4),
            memory_mib: windagent_protocol::v3::SafeU64::new(8192),
            disk_gib: windagent_protocol::v3::SafeU64::new(64),
            vm_name: None,
            shared_sessions: true,
            ..AgentVmSettings::default()
        }),
    );
    assert_eq!(
        configured.configured_spec(),
        AgentVmSpec {
            processors: 4,
            memory_mib: 8192,
            disk_gib: 64,
        }
    );
}

#[test]
fn script_attach_kill_detach_va_quote_an_toan() {
    let attach = attach_session_script("sess-a").expect("script");
    for needle in [
        "/agents/sess-a/work",
        "/agents/sess-a/home",
        "/agents/sess-a/tmp",
        "/agents/sess-a/journal",
        "/sys/fs/cgroup/windagent/sess-a",
        "/sys/fs/cgroup/cgroup.controllers",
        "cgroup v2 không có trong guest",
    ] {
        assert!(attach.contains(needle), "thiếu {needle}: {attach}");
    }
    let kill = kill_session_script("sess-a").expect("script");
    assert!(kill.contains("cgroup.kill"));
    assert!(kill.contains("cgroup.procs"));
    assert!(kill.contains("kill -9"));
    let detach = detach_session_script("sess-a", true).expect("script");
    assert!(detach.contains("rm -rf /agents/sess-a"));
    assert!(detach.contains("rmdir /sys/fs/cgroup/windagent/$sid"));
    let keep = detach_session_script("sess-a", false).expect("script");
    assert!(!keep.contains("rm -rf"));
    assert!(keep.contains("/agents/sess-a/pids"));

    let cmd = session_spawn_command(
        "sess-a",
        &[
            "/bin/echo".to_string(),
            "a b; rm -rf /".to_string(),
            "it's".to_string(),
        ],
    )
    .expect("command");
    assert!(cmd.contains("exec \"$@\""), "{cmd}");
    assert!(
        cmd.contains("set -- /bin/echo 'a b; rm -rf /' 'it'\\''s'"),
        "{cmd}"
    );
    assert!(cmd.contains("/sys/fs/cgroup/windagent/sess-a/cgroup.procs"));
    assert!(cmd.contains("else echo $$ >> /agents/sess-a/pids"));

    let env = session_spawn_env(
        "sess-a",
        &[
            ("HOME".to_string(), "/agents/sess-a/custom".to_string()),
            ("FOO".to_string(), "bar".to_string()),
        ],
    )
    .expect("env");
    assert!(env.contains(&("HOME".to_string(), "/agents/sess-a/custom".to_string())));
    assert!(env.contains(&("TMPDIR".to_string(), "/agents/sess-a/tmp".to_string())));
    assert!(env.contains(&("FOO".to_string(), "bar".to_string())));
    assert!(session_spawn_env("sess-a", &[("BAD=KEY".to_string(), "x".to_string())]).is_err());

    for bad in ["", "..", "../x", "a/b", "a b", "a;rm -rf /"] {
        assert!(attach_session_script(bad).is_err(), "phải từ chối {bad:?}");
        assert!(kill_session_script(bad).is_err(), "phải từ chối {bad:?}");
        assert!(
            detach_session_script(bad, true).is_err(),
            "phải từ chối {bad:?}"
        );
        assert!(
            session_spawn_command(bad, &["true".to_string()]).is_err(),
            "phải từ chối {bad:?}"
        );
    }
    assert!(session_spawn_command("sess-a", &[]).is_err());
    assert!(
        attach_session_script("sess-a")
            .unwrap()
            .contains("/agents/sess-a")
    );
    assert!(validate_binary_name("windagent-runtime").is_ok());
    assert!(validate_binary_name("a b").is_err());
    assert!(validate_binary_name("../x").is_err());
}

#[test]
fn admission_nguong_dia_15_va_ram_512_mib() {
    assert_eq!(admission_refusal(1000, 150, Some(1024 * 1024)), None);
    let low_disk = admission_refusal(1000, 149, Some(1024 * 1024)).expect("từ chối");
    assert!(low_disk.contains("15%"), "{low_disk}");
    assert!(low_disk.contains("Không đủ chỗ trống"), "{low_disk}");
    assert_eq!(admission_refusal(1000, 500, Some(512 * 1024)), None);
    let low_mem = admission_refusal(1000, 500, Some(512 * 1024 - 1)).expect("từ chối");
    assert!(low_mem.contains("512 MiB"), "{low_mem}");
    assert!(low_mem.contains("Không đủ RAM trống"), "{low_mem}");
    assert!(admission_refusal(0, 0, Some(1024 * 1024)).is_some());
    assert!(admission_refusal(1000, 500, None).is_some());
}

#[test]
fn parse_df_du_va_meminfo() {
    let df = "Filesystem     1B-blocks        Used   Available Capacity Mounted on\n/dev/root    42949672960 10737418240 32212254720      25% /agents\n";
    assert_eq!(parse_df_bytes(df), Some((42_949_672_960, 32_212_254_720)));
    let du =
        "1234\t/agents/sess-a\n56\t/agents/sess-b\nnot-a-number\t/agents/x\n7\t/agents/../bad\n";
    let sessions = parse_du_bytes(du);
    assert_eq!(
        sessions,
        vec![
            AgentVmSessionUsage {
                session_id: "sess-a".to_string(),
                used_bytes: 1234
            },
            AgentVmSessionUsage {
                session_id: "sess-b".to_string(),
                used_bytes: 56
            },
        ]
    );
    let combined = format!("@@DF\n{df}@@DU\n{du}");
    let usage = parse_disk_usage_output(&combined).expect("parse");
    assert_eq!(usage.total_bytes, 42_949_672_960);
    assert_eq!(usage.free_bytes, 32_212_254_720);
    assert_eq!(usage.sessions[0].session_id, "sess-a");
    assert_eq!(usage.sessions.len(), 2);
    assert!(parse_disk_usage_output("@@DF\n@@DU\n").is_err());

    let mem =
        "MemTotal:       16777216 kB\nMemFree:         1234 kB\nMemAvailable:    4194304 kB\n";
    assert_eq!(parse_meminfo_field(mem, "MemTotal"), Some(16_777_216));
    assert_eq!(parse_meminfo_field(mem, "MemAvailable"), Some(4_194_304));
    assert_eq!(parse_meminfo_field(mem, "MemMissing"), None);
}

#[test]
fn cleanup_script_chi_don_phien_ranh_qua_han() {
    let script = cleanup_finished_script(3600);
    for needle in [
        "for d in /agents/*",
        "/sys/fs/cgroup/windagent/$sid",
        "cgroup.procs",
        "age=$((now - mtime))",
        "-ge 3600",
        "rm -rf \"$d\"",
        "case \"$sid\"",
    ] {
        assert!(script.contains(needle), "thiếu {needle}: {script}");
    }
    let selected = cleanup_selected_sessions_script(&["sess-1".to_string(), "sess-2".to_string()])
        .expect("selected script");
    assert!(selected.contains("for sid in sess-1 sess-2;"));
    assert!(selected.contains("cgroup.procs"));
    assert!(selected.contains("rm -rf \"$d\""));
    assert!(cleanup_selected_sessions_script(&["../bad".to_string()]).is_err());
}

struct FakeClock {
    wall_ms: std::sync::atomic::AtomicI64,
}

impl FakeClock {
    fn new(wall_ms: i64) -> Self {
        Self {
            wall_ms: std::sync::atomic::AtomicI64::new(wall_ms),
        }
    }

    fn advance_ms(&self, delta_ms: i64) {
        self.wall_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl crate::base::clock::Clock for FakeClock {
    fn wall_ms(&self) -> i64 {
        self.wall_ms.load(Ordering::SeqCst)
    }

    fn mono_ms(&self) -> i64 {
        self.wall_ms.load(Ordering::SeqCst)
    }
}

struct FakeCleanupBackend {
    running: bool,
    disk: AgentVmDiskUsage,
    candidates: Vec<CleanupCandidate>,
    removed: StdMutex<Vec<String>>,
}

impl CleanupBackend for FakeCleanupBackend {
    fn is_vm_running(
        &self,
        _vm: &str,
    ) -> futures_util::future::BoxFuture<'_, Result<bool, String>> {
        let running = self.running;
        Box::pin(async move { Ok(running) })
    }

    fn collect_state(
        &self,
        _vm: &str,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<(AgentVmDiskUsage, Vec<CleanupCandidate>), String>,
    > {
        let disk = self.disk.clone();
        let candidates = self.candidates.clone();
        Box::pin(async move { Ok((disk, candidates)) })
    }

    fn cleanup_sessions<'a>(
        &'a self,
        _vm: &'a str,
        session_ids: &'a [String],
    ) -> futures_util::future::BoxFuture<'a, Result<u64, String>> {
        Box::pin(async move {
            self.removed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(session_ids.iter().cloned());
            Ok(session_ids.len() as u64)
        })
    }
}

/// Q-G7-18 với đồng hồ giả: giữ đủ 7 ngày sau khi ChangeSet được áp dụng/bỏ;
/// không bao giờ xóa phiên đang chạy hoặc ChangeSet còn chờ duyệt.
#[tokio::test]
async fn cleanup_q_g7_18_respects_7_days_and_protects_running_and_pending() {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    let t0: i64 = 1_800_000_000_000;
    let clock = FakeClock::new(t0 + 6 * DAY_MS + 23 * 3_600_000); // 6 ngày 23 giờ

    let backend = FakeCleanupBackend {
        running: true,
        disk: AgentVmDiskUsage {
            total_bytes: 1000,
            free_bytes: 500, // 50% trống (không thiếu đĩa)
            sessions: Vec::new(),
        },
        candidates: vec![
            CleanupCandidate {
                session_id: "sess-settled".to_string(),
                running: false,
                finished_at_ms: Some(t0 - DAY_MS),
                changeset: SessionChangeSetState::Settled { settled_at_ms: t0 },
                used_bytes: 100,
            },
            CleanupCandidate {
                session_id: "sess-pending".to_string(),
                running: false,
                finished_at_ms: Some(t0 - 30 * DAY_MS),
                changeset: SessionChangeSetState::PendingReview,
                used_bytes: 100,
            },
            CleanupCandidate {
                session_id: "sess-running".to_string(),
                running: true,
                finished_at_ms: Some(t0 - 30 * DAY_MS),
                changeset: SessionChangeSetState::Settled {
                    settled_at_ms: t0 - 30 * DAY_MS,
                },
                used_bytes: 100,
            },
            CleanupCandidate {
                session_id: "sess-no-cs".to_string(),
                running: false,
                finished_at_ms: Some(t0),
                changeset: SessionChangeSetState::None,
                used_bytes: 50,
            },
        ],
        removed: StdMutex::new(Vec::new()),
    };

    // Trước mốc 7 ngày: không xóa phiên nào.
    let removed_before = run_scheduled_cleanup_pass(&clock, &backend, "default")
        .await
        .expect("pass 1");
    assert_eq!(removed_before, 0);
    assert!(backend.removed.lock().unwrap().is_empty());

    // Nhích đồng hồ qua mốc 7 ngày (+1 giờ): chỉ dọn sess-settled và sess-no-cs.
    clock.advance_ms(3_600_000);
    let removed_after = run_scheduled_cleanup_pass(&clock, &backend, "default")
        .await
        .expect("pass 2");
    assert_eq!(removed_after, 2);
    let removed = backend.removed.lock().unwrap().clone();
    assert_eq!(removed, vec!["sess-settled", "sess-no-cs"]);
}

/// Q-G7-18: đĩa còn trống < 20% thì dọn sớm phiên đã kết thúc (cũ nhất trước)
/// cho tới khi trống ≥ 20%, vẫn không bao giờ xóa phiên đang chạy hoặc ChangeSet chờ duyệt.
#[tokio::test]
async fn cleanup_q_g7_18_evicts_early_under_20_percent_free_oldest_first() {
    const HOUR_MS: i64 = 3_600_000;
    let t0: i64 = 1_800_000_000_000;
    let clock = FakeClock::new(t0 + 5 * HOUR_MS);

    let backend = FakeCleanupBackend {
        running: true,
        disk: AgentVmDiskUsage {
            total_bytes: 1000,
            free_bytes: 100, // 10% trống (< 20%)
            sessions: Vec::new(),
        },
        candidates: vec![
            CleanupCandidate {
                session_id: "sess-running".to_string(),
                running: true,
                finished_at_ms: Some(t0),
                changeset: SessionChangeSetState::None,
                used_bytes: 300,
            },
            CleanupCandidate {
                session_id: "sess-pending".to_string(),
                running: false,
                finished_at_ms: Some(t0),
                changeset: SessionChangeSetState::PendingReview,
                used_bytes: 300,
            },
            CleanupCandidate {
                session_id: "sess-newer".to_string(),
                running: false,
                finished_at_ms: Some(t0 + 4 * HOUR_MS),
                changeset: SessionChangeSetState::Settled {
                    settled_at_ms: t0 + 4 * HOUR_MS,
                },
                used_bytes: 120,
            },
            CleanupCandidate {
                session_id: "sess-oldest".to_string(),
                running: false,
                finished_at_ms: Some(t0 + HOUR_MS),
                changeset: SessionChangeSetState::Settled {
                    settled_at_ms: t0 + HOUR_MS,
                },
                used_bytes: 60,
            },
            CleanupCandidate {
                session_id: "sess-middle".to_string(),
                running: false,
                finished_at_ms: Some(t0 + 2 * HOUR_MS),
                changeset: SessionChangeSetState::Settled {
                    settled_at_ms: t0 + 2 * HOUR_MS,
                },
                used_bytes: 60,
            },
        ],
        removed: StdMutex::new(Vec::new()),
    };

    // 100 + 60 (oldest) = 160 (< 200), + 60 (middle) = 220 (>= 200) → dừng, giữ lại sess-newer!
    let removed_count = run_scheduled_cleanup_pass(&clock, &backend, "default")
        .await
        .expect("early cleanup");
    assert_eq!(removed_count, 2);
    let removed = backend.removed.lock().unwrap().clone();
    assert_eq!(removed, vec!["sess-oldest", "sess-middle"]);
}

/// Khi AgentVm chưa chạy, lịch dọn bỏ qua mà không cố khởi động máy ảo.
#[tokio::test]
async fn cleanup_q_g7_18_skips_when_agent_vm_not_running() {
    let clock = FakeClock::new(1_800_000_000_000);
    let backend = FakeCleanupBackend {
        running: false,
        disk: AgentVmDiskUsage::default(),
        candidates: Vec::new(),
        removed: StdMutex::new(Vec::new()),
    };
    let removed = run_scheduled_cleanup_pass(&clock, &backend, "default")
        .await
        .expect("skip when stopped");
    assert_eq!(removed, 0);
}

#[test]
fn processes_chi_giu_pid_trong_cgroup_cua_phien() {
    let stdout = "\
@@CGROUP
101
102
@@PROC
101\t1\t0\t1024\t42\tbash -l
102\t101\t0\t512\t7\t/tmp/busy
103\t1\t1000\t2048\t3\ttien-trinh-phien-khac
";
    let rows = parse_cgroup_processes(stdout);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].pid.get(), 101);
    assert_eq!(rows[0].user.as_deref(), Some("root"));
    assert_eq!(rows[0].command, "bash -l");
    assert_eq!(rows[1].pid.get(), 102);
    assert_eq!(rows[1].rss_bytes.map(|v| v.get()), Some(512 * 1024));
    assert!(
        rows.iter().all(|row| row.pid.get() != 103),
        "không được lẫn tiến trình cgroup khác: {rows:?}"
    );
}

#[test]
fn orphans_bo_qua_phien_con_song_va_tien_to_duoc_bao_ve() {
    let text = "\
@@DIRS
sess-live 100
sess-orphan 2048
guitpl-temp 4096
sess-protect 50
../evil 10
";
    let live: HashSet<String> = ["sess-live".to_string()].into_iter().collect();
    let protected = vec!["guitpl-".to_string(), "sess-protect".to_string()];
    let found = parse_shared_orphan_dirs(text, &live, &protected);
    assert_eq!(found, vec![("sess-orphan".to_string(), 2048)]);
}

#[test]
fn parse_session_usage_doc_cpu_mem_va_gioi_han() {
    let text = "\
@@CPU
usage_usec 123456
nr_periods 10
@@MEM
4096
@@CPUMAX
max 100000
@@MEMMAX
max
";
    let usage = parse_session_usage(text).expect("usage");
    assert_eq!(usage.cpu_usage_usec.get(), 123456);
    assert_eq!(usage.memory_bytes.get(), 4096);
    assert_eq!(usage.cpu_max_quota_us, None);
    assert_eq!(usage.cpu_max_period_us.get(), 100_000);
    assert_eq!(usage.memory_max_bytes, None);

    let limited = "\
@@CPU
usage_usec 10
@@MEM
2048
@@CPUMAX
50000 100000
@@MEMMAX
536870912
";
    let usage = parse_session_usage(limited).expect("usage");
    assert_eq!(usage.cpu_max_quota_us.map(|v| v.get()), Some(50000));
    assert_eq!(usage.memory_max_bytes.map(|v| v.get()), Some(536_870_912));

    let script = session_limits_script("sess-a", Some(150), Some(512)).expect("script");
    assert!(
        script.contains("echo '150000 100000' > \"$cg/cpu.max\""),
        "{script}"
    );
    assert!(
        script.contains("echo 536870912 > \"$cg/memory.max\""),
        "{script}"
    );
    let unlimited = session_limits_script("sess-a", Some(0), Some(0)).expect("script");
    assert!(unlimited.contains("'max 100000'"), "{unlimited}");
    assert!(
        unlimited.contains("echo max > \"$cg/memory.max\""),
        "{unlimited}"
    );
}

#[test]
fn tran_vcpu_va_ram_lay_tu_settings_agent_vm() {
    let root = VmRoot::new(std::env::temp_dir().join("wa-agent-vm-ceiling"));
    let service = AgentVmService::from_settings(
        &root,
        Some(&AgentVmSettings {
            processors: windagent_protocol::v3::SafeU64::new(2),
            memory_mib: windagent_protocol::v3::SafeU64::new(2048),
            disk_gib: windagent_protocol::v3::SafeU64::new(4),
            vm_name: None,
            shared_sessions: true,
            autoscale_cpu: true,
            autoscale_memory: true,
            max_vcpu: Some(windagent_protocol::v3::SafeU64::new(4)),
            max_memory_mib: Some(windagent_protocol::v3::SafeU64::new(6144)),
        }),
    );
    assert_eq!(service.effective_max_vcpu(2), 4);
    assert_eq!(service.effective_max_vcpu(8), 8);
    assert_eq!(service.effective_memory_capacity_mib(2048), 6144);
    assert_eq!(service.effective_memory_capacity_mib(8192), 8192);
    assert_eq!(service.autoscale_flags(), (true, true));
    service.set_autoscale_flags(Some(false), None);
    assert_eq!(service.autoscale_flags(), (false, true));
}
