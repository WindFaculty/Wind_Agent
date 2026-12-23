//! PH22 follow-up: controlled rollback RPC `company/orchestration_core.rollback`
//! (refuses active company work, schedules restore on next host start) and
//! backup retention.

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, error_code};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    BackgroundSettings, Budget, BudgetPeriod, BudgetScope, CompanySettings, HostSettings,
    OrchestrationSettings, SafeU64,
};

fn write_settings(profile: &ProfileFixture, mutate: impl FnOnce(&mut HostSettings)) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.background = Some(BackgroundSettings::default());
    settings.budgets = vec![Budget {
        id: "bg".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Month,
        limit_usd: "100".to_string(),
    }];
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        min_free_disk_gb: SafeU64::new(0),
        ..OrchestrationSettings::default()
    });
    settings.company = Some(CompanySettings {
        enabled: true,
        orchestration_core: true,
        require_background_budget: true,
        ..CompanySettings::default()
    });
    mutate(&mut settings);
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn set_credential(host: &mut HostProcess, provider: &str) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": provider, "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{provider}: {res}");
}

fn model_ref(provider: &str) -> Value {
    json!({ "provider_id": provider, "model_id": provider })
}

fn seed_org(host: &mut HostProcess, provider: &str) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        let res = host.request(
            "company/org/upsert",
            json!({
                "department": { "id": id, "name": name, "path": id, "enabled": true }
            }),
        );
        assert!(res.get("error").is_none(), "{res}");
    }
    let employees = [
        ("ceo", "CEO", "exec", None, "ceo"),
        ("eng-1", "Eng One", "eng", Some("ceo"), "engineer"),
        ("reviewer", "Reviewer", "qa", Some("ceo"), "reviewer"),
    ];
    for (id, name, dept, reports_to, role) in employees {
        let mut employee = json!({
            "id": id,
            "name": name,
            "title": name,
            "department_id": dept,
            "role_template": role,
            "harness": { "type": "native" },
            "model_policy": {
                "free_first": true,
                "default_model": model_ref(provider),
                "light": [model_ref(provider)],
                "standard": [model_ref(provider)],
                "strong": [model_ref(provider)]
            },
            "skills": [],
            "mcp_servers": [],
            "acp_agents": [],
            "connector_accounts": [],
            "execution": "host",
            "max_parallel_runs": 1,
            "autonomy": "auto_inside_policy",
            "enabled": true,
            "created_ms": 1,
            "updated_ms": 1
        });
        if let Some(manager) = reports_to {
            employee["reports_to"] = json!(manager);
        }
        let res = host.request("company/employee/upsert", json!({ "employee": employee }));
        assert!(res.get("error").is_none(), "{res}");
    }
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let status = command.status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn wait_until<T>(label: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn rollback_rpc_schedules_restore_and_restart_returns_to_legacy_path() {
    let profile = ProfileFixture::new();
    write_settings(&profile, |_| {});
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace = tempfile::tempdir().expect("workspace temp");
    host.open_workspace(workspace.path());

    let backups_dir = profile.root().join("backups");
    let backup_name = fs::read_dir(&backups_dir)
        .expect("backups dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("company-orch-") && name.ends_with(".sqlite"))
        .expect("migration backup");

    // Invalid backup selections are rejected before anything is scheduled.
    fs::write(backups_dir.join("notes.txt"), b"x").expect("notes");
    let outside = tempfile::tempdir().expect("outside");
    let outside_file = outside.path().join("company-orch-1.sqlite");
    fs::write(&outside_file, b"x").expect("outside file");
    let bad_name = host.request(
        "company/orchestration_core.rollback",
        json!({ "backup": "notes.txt" }),
    );
    assert_eq!(error_code(&bad_name), "invalid_params", "{bad_name}");
    let outside_attempt = host.request(
        "company/orchestration_core.rollback",
        json!({ "backup": outside_file.to_string_lossy() }),
    );
    assert_eq!(
        error_code(&outside_attempt),
        "invalid_params",
        "{outside_attempt}"
    );
    let missing = host.request(
        "company/orchestration_core.rollback",
        json!({ "backup": "company-orch-999.sqlite" }),
    );
    assert_eq!(error_code(&missing), "not_found", "{missing}");
    let marker = profile
        .root()
        .join("config")
        .join("company-orch-restore.json");
    assert!(!marker.exists(), "failed attempts must not leave a marker");

    // Explicit backup name schedules the restore.
    let scheduled = host.request(
        "company/orchestration_core.rollback",
        json!({ "backup": backup_name }),
    );
    assert!(scheduled.get("error").is_none(), "{scheduled}");
    assert_eq!(scheduled["result"]["restart_required"], true, "{scheduled}");
    assert!(
        scheduled["result"]["backup_path"]
            .as_str()
            .unwrap_or_default()
            .ends_with(&backup_name),
        "{scheduled}"
    );
    assert!(marker.is_file());
    let settings = host.request("settings/get", json!({}));
    assert_eq!(
        settings["result"]["settings"]["company"]["orchestration_core"], false,
        "{settings}"
    );
    // Until the restart, the old path is still blocked and a second rollback
    // request is refused while the restore is pending.
    let blocked = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver" }),
    );
    assert_eq!(error_code(&blocked), "policy_denied", "{blocked}");
    let again = host.request("company/orchestration_core.rollback", json!({}));
    assert_eq!(error_code(&again), "lifecycle_conflict", "{again}");
    assert_eq!(host.shutdown().code(), Some(0));

    // Restart: the pending restore runs before SQLite opens; legacy path works.
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    assert!(!marker.exists(), "restore marker must be consumed");
    let settings = host.request("settings/get", json!({}));
    assert_eq!(
        settings["result"]["settings"]["company"]["orchestration_core"], false,
        "{settings}"
    );
    let workspace = tempfile::tempdir().expect("workspace temp");
    host.open_workspace(workspace.path());
    let started = host.request(
        "company/start",
        json!({ "goal_title": "Legacy goal", "goal_statement": "Run on old path" }),
    );
    assert!(started.get("error").is_none(), "{started}");
    let tasks = host.request("company/task/list", json!({}));
    let tasks = tasks["result"]["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0]["kind"], "synthesis");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn rollback_refuses_active_company_dispatch_then_succeeds_when_idle() {
    let release = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&release),
        "xong".to_string(),
    )]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock");
    host.open_workspace(repo.path());
    seed_org(&mut host, "mock");

    let started = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    assert!(started.get("error").is_none(), "{started}");
    // Wait until the CEO worker is dispatched and blocked in the mock model.
    let run_id = wait_until("company run", Duration::from_secs(30), || {
        let runs = host.request("orch/run.list", json!({}));
        runs["result"]["runs"]
            .as_array()
            .and_then(|runs| runs.first())
            .and_then(|run| run["id"].as_str().map(str::to_string))
    });
    wait_until("active dispatch", Duration::from_secs(30), || {
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        let active = detail["result"]["dispatches"]
            .as_array()
            .is_some_and(|dispatches| {
                dispatches
                    .iter()
                    .any(|dispatch| dispatch["state"] == "dispatched")
            });
        active.then_some(())
    });

    let refused = host.request("company/orchestration_core.rollback", json!({}));
    assert_eq!(error_code(&refused), "lifecycle_conflict", "{refused}");
    let marker = profile
        .root()
        .join("config")
        .join("company-orch-restore.json");
    assert!(!marker.exists());
    let settings = host.request("settings/get", json!({}));
    assert_eq!(
        settings["result"]["settings"]["company"]["orchestration_core"], true,
        "{settings}"
    );

    // Release the worker; it finishes (invalid plan -> task failed) and the
    // dispatch becomes terminal, so rollback can be scheduled with the
    // default backup from the applied migration marker.
    release.store(true, Ordering::SeqCst);
    wait_until("dispatch terminal", Duration::from_secs(60), || {
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        let done = detail["result"]["dispatches"]
            .as_array()
            .is_some_and(|dispatches| {
                !dispatches.is_empty()
                    && dispatches.iter().all(|dispatch| {
                        matches!(
                            dispatch["state"].as_str(),
                            Some("completed" | "failed" | "circuit_broken")
                        )
                    })
            });
        done.then_some(())
    });
    let scheduled = host.request("company/orchestration_core.rollback", json!({}));
    assert!(scheduled.get("error").is_none(), "{scheduled}");
    assert_eq!(scheduled["result"]["restart_required"], true, "{scheduled}");
    assert!(marker.is_file());
    assert_eq!(host.shutdown().code(), Some(0));
}
