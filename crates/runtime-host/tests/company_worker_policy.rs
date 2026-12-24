//! Company worker GitGuard + autonomy policy (DES-ORCH-020): core and legacy
//! paths through the real host binary and mock providers.

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    BackgroundSettings, Budget, BudgetPeriod, BudgetScope, CompanySettings, HostSettings,
    OrchestrationSettings, SafeU64, SafetyJudgeSettings,
};

fn write_settings(profile: &ProfileFixture, core: bool, mutate: impl FnOnce(&mut HostSettings)) {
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
        orchestration_core: core,
        require_background_budget: true,
        review_rounds_before_escalation: SafeU64::new(2),
        require_independent_reviewer: true,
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

fn set_credentials(host: &mut HostProcess) {
    for provider in ["mock-ceo", "mock-eng", "mock-reviewer"] {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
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

fn wait_for<T>(label: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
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

fn model_ref(provider: &str) -> Value {
    json!({ "provider_id": provider, "model_id": provider })
}

#[allow(clippy::too_many_arguments)]
fn employee_json(
    id: &str,
    name: &str,
    title: &str,
    dept: &str,
    reports_to: Option<&str>,
    role: &str,
    provider: &str,
    autonomy: &str,
    mcp_servers: &[&str],
    acp_agents: &[&str],
) -> Value {
    let mut employee = json!({
        "id": id,
        "name": name,
        "title": title,
        "department_id": dept,
        "role_template": role,
        "harness": { "type": "native" },
        "model_policy": {
            "free_first": true,
            "default_model": model_ref(provider),
            "light": [model_ref(provider)],
            "standard": [model_ref(provider)],
            "strong": [model_ref(provider)],
        },
        "skills": [],
        "mcp_servers": mcp_servers,
        "acp_agents": acp_agents,
        "connector_accounts": [],
        "execution": "host",
        "max_parallel_runs": 1,
        "autonomy": autonomy,
        "enabled": true,
        "created_ms": 1,
        "updated_ms": 1,
    });
    if let Some(manager) = reports_to {
        employee["reports_to"] = json!(manager);
    }
    employee
}

fn seed_org(host: &mut HostProcess, eng_autonomy: &str, eng_acp: &[&str]) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        let res = host.request(
            "company/org/upsert",
            json!({ "department": { "id": id, "name": name, "path": id, "enabled": true } }),
        );
        assert!(res.get("error").is_none(), "{res}");
    }
    for employee in [
        employee_json(
            "ceo",
            "CEO",
            "Chief Executive",
            "exec",
            None,
            "ceo",
            "mock-ceo",
            "auto_inside_policy",
            &[],
            &[],
        ),
        employee_json(
            "eng-1",
            "Eng One",
            "Engineer",
            "eng",
            Some("ceo"),
            "engineer",
            "mock-eng",
            eng_autonomy,
            &[],
            eng_acp,
        ),
        employee_json(
            "reviewer",
            "Reviewer",
            "Independent Reviewer",
            "qa",
            Some("ceo"),
            "reviewer",
            "mock-reviewer",
            "auto_inside_policy",
            &[],
            &[],
        ),
    ] {
        let res = host.request("company/employee/upsert", json!({ "employee": employee }));
        assert!(res.get("error").is_none(), "{res}");
    }
}

fn company_tasks(host: &mut HostProcess) -> Vec<Value> {
    let res = host.request("company/task/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["tasks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn schedule_for(host: &mut HostProcess, employee_id: &str) -> String {
    let res = host.request("schedule/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["schedules"]
        .as_array()
        .expect("schedules")
        .iter()
        .find(|schedule| schedule["employee_id"] == employee_id)
        .and_then(|schedule| schedule["id"].as_str())
        .unwrap_or_else(|| panic!("schedule for {employee_id} not found: {res}"))
        .to_string()
}

fn approvals(host: &mut HostProcess) -> Vec<Value> {
    let res = host.request("approvals/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["approvals"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn orch_approval_kinds(profile: &ProfileFixture) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
        .expect("open scheduler db");
    let mut stmt = conn
        .prepare("SELECT kind, state FROM orch_approvals ORDER BY rowid")
        .expect("prepare orch approvals");
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("query orch approvals");
    rows.collect::<Result<Vec<_>, _>>()
        .expect("collect orch approvals")
}

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
}

fn approval_body(host: &mut HostProcess, run_id: &str) -> String {
    let res = host.request("orch/message.list", json!({ "run_id": run_id }));
    res["result"]["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message["kind"] == "approval")
                .filter_map(|message| message["body"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn audit_records(profile: &ProfileFixture) -> Vec<Value> {
    let dir = profile.root().join("audit");
    let mut records = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return records;
    };
    for entry in entries.flatten() {
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                records.push(value);
            }
        }
    }
    records
}

fn permission_audits(profile: &ProfileFixture) -> Vec<Value> {
    audit_records(profile)
        .into_iter()
        .filter(|record| record["kind"] == "permission")
        .collect()
}

fn set_judge(host: &mut HostProcess, verdict: &str) {
    let response = host.request(
        "debug/set_test_safety_verdict",
        json!({ "verdict": verdict }),
    );
    assert!(response.get("error").is_none(), "{response}");
}

fn delete_patch(path: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "apply_patch",
        json!({ "patch": format!("*** Begin Patch\n*** Delete File: {path}\n*** End Patch") }),
    )])
}

struct Setup {
    profile: ProfileFixture,
    host: HostProcess,
    _ceo: MockProvider,
    worker: MockProvider,
    _reviewer: MockProvider,
    ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>>,
    repo: tempfile::TempDir,
}

impl Setup {
    fn new(
        core: bool,
        eng_autonomy: &str,
        eng_acp: &[&str],
        worker_steps: Vec<MockStep>,
        repo_files: &[(&str, &str)],
        mutate: impl FnOnce(&mut HostSettings),
    ) -> Self {
        let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
        let ceo = MockProvider::start(vec![
            MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
            MockStep::Text("plan written".to_string()),
        ]);
        let worker = MockProvider::start(worker_steps);
        let reviewer = MockProvider::start(vec![]);
        let profile = ProfileFixture::new();
        profile.write_catalog(&[
            ("mock-ceo".to_string(), ceo.port),
            ("mock-eng".to_string(), worker.port),
            ("mock-reviewer".to_string(), reviewer.port),
        ]);
        write_settings(&profile, core, mutate);
        let repo = git_repo(repo_files);
        let mut host = HostProcess::spawn(&profile);
        host.initialize();
        set_credentials(&mut host);
        let _workspace_id = host.open_workspace(repo.path());
        seed_org(&mut host, eng_autonomy, eng_acp);
        Self {
            profile,
            host,
            _ceo: ceo,
            worker,
            _reviewer: reviewer,
            ceo_calls,
            repo,
        }
    }

    fn start_company_work(&mut self) -> String {
        let started = self.host.request(
            "company/start",
            json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
        );
        assert!(started.get("error").is_none(), "{started}");
        let goal_id = started["result"]["goal_id"]
            .as_str()
            .expect("goal id")
            .to_string();
        let plan = json!({
            "goal_id": goal_id,
            "tasks": [{
                "key": "t1",
                "title": "Build it",
                "department": "eng",
                "brief": "do it",
                "acceptance": ["works"],
                "depends_on": []
            }]
        });
        let body = format!("```json\n{plan}\n```");
        *self.ceo_calls.lock().unwrap() = Some(vec![tool(
            "write_plan",
            json!({ "title": "Plan", "body": body }),
        )]);
        let work = wait_for("ceo plan work task", Duration::from_secs(60), || {
            let tasks = company_tasks(&mut self.host);
            tasks
                .iter()
                .find(|task| task["title"] == "Build it" && task["state"] == "ready")
                .cloned()
        });
        assert_eq!(work["kind"], "work");
        assert_eq!(work["assignee"], "eng-1");
        work["id"].as_str().unwrap().to_string()
    }

    fn run_eng(&mut self) {
        let schedule = schedule_for(&mut self.host, "eng-1");
        let res = self
            .host
            .request("schedule/run_now", json!({ "schedule_id": schedule }));
        assert!(res.get("error").is_none(), "{res}");
    }

    fn wait_work_state(&mut self, work_id: &str, state: &str, timeout: Duration) {
        wait_for(state, timeout, || {
            let tasks = company_tasks(&mut self.host);
            tasks
                .iter()
                .find(|task| task["id"] == work_id && task["state"] == state)
                .cloned()
        });
    }

    fn worker_requests(&self) -> String {
        self.worker
            .requests()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn decide(host: &mut HostProcess, entry: &Value, decision: &str) -> Value {
    let mut params = json!({
        "run_id": entry["run_id"],
        "action_key": entry["action_key"],
        "decision": decision,
    });
    if let Some(dispatch_id) = entry.get("dispatch_id").filter(|value| !value.is_null()) {
        params["dispatch_id"] = dispatch_id.clone();
    }
    host.request("approvals/decide", params)
}

fn wait_approval(host: &mut HostProcess, timeout: Duration) -> Vec<Value> {
    wait_for("pending approval", timeout, || {
        let list = approvals(host);
        (!list.is_empty()).then_some(list)
    })
}

// ---------------------------------------------------------------------------
// Core path (company.orchestration_core=true)
// ---------------------------------------------------------------------------

#[test]
fn core_git_guard_blocks_git_commands_and_hook_paths() {
    let mut setup = Setup::new(
        true,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![
                tool(
                    "run_command",
                    json!({ "command": "git commit -m hack", "shell": "cmd" }),
                ),
                tool(
                    "run_command",
                    json!({ "command": "git push origin main", "shell": "cmd" }),
                ),
                tool(
                    "write_file",
                    json!({ "path": ".husky/pre-commit", "content": "hack" }),
                ),
                tool(
                    "run_command",
                    json!({ "command": "echo hack > .git/config", "shell": "cmd" }),
                ),
            ]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    let requests = setup.worker_requests();
    assert!(
        requests.contains("Worker công ty không được chạy `git commit`"),
        "{requests}"
    );
    assert!(
        requests.contains("Worker công ty không được chạy `git push`"),
        "{requests}"
    );
    assert!(
        requests.contains(
            "Worker công ty không được ghi/sửa/xóa tệp dưới đường dẫn bảo vệ hook `.husky`"
        ),
        "{requests}"
    );
    assert!(
        requests.contains(
            "Worker công ty không được ghi/sửa/xóa tệp dưới đường dẫn bảo vệ hook `.git`"
        ),
        "{requests}"
    );
    assert!(approvals(&mut setup.host).is_empty());
    assert!(permission_audits(&setup.profile).is_empty());
    assert!(!setup.repo.path().join(".husky").exists());
    let count = std::process::Command::new("git")
        .creation_flags(0x08000000)
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(setup.repo.path())
        .output()
        .expect("git rev-list");
    assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn core_ask_always_asks_human_for_delete_even_with_judge_allow() {
    let mut setup = Setup::new(
        true,
        "ask_always",
        &[],
        vec![
            delete_patch("victim.txt"),
            delete_patch("victim.txt"),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "delete", "{entry}");
    let run_id = single_run_id(&mut setup.host);
    let body = approval_body(&mut setup.host, &run_id);
    assert!(
        body.contains("scope: human_only (ask_always: chỉ người duyệt)"),
        "{body}"
    );
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "allow");
    assert!(decided.get("error").is_none(), "{decided}");
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    assert!(approvals(&mut setup.host).is_empty());
    let audits = permission_audits(&setup.profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "allow");
    assert_eq!(audits[0]["data"]["scope"], "human_only");
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn core_auto_levels_go_through_judge_and_audit() {
    for autonomy in ["auto_inside_policy", "unsupervised"] {
        let mut setup = Setup::new(
            true,
            autonomy,
            &[],
            vec![
                delete_patch("victim.txt"),
                MockStep::Text("finished".to_string()),
            ],
            &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
            |_| {},
        );
        set_judge(&mut setup.host, "allow");
        let work_id = setup.start_company_work();
        setup.run_eng();
        setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
        assert!(
            approvals(&mut setup.host).is_empty(),
            "{autonomy}: auto approval must not park a human row"
        );
        assert!(
            orch_approval_kinds(&setup.profile).is_empty(),
            "{autonomy}: auto approval must not create orch_approvals rows"
        );
        let audits = permission_audits(&setup.profile);
        assert_eq!(audits.len(), 1, "{autonomy}: {audits:?}");
        let data = &audits[0]["data"];
        assert_eq!(data["approver"], format!("policy:{autonomy}"), "{data}");
        assert_eq!(data["decision"], "allow", "{data}");
        assert_eq!(data["scope"], "coordinator", "{data}");
        assert_eq!(data["autonomy"], autonomy, "{data}");
        assert_eq!(data["category"], "delete", "{data}");
        assert_eq!(data["judge"]["verdict"], "allow", "{data}");
        assert!(
            data["details"]
                .as_str()
                .is_some_and(|details| details.contains("victim.txt")),
            "{data}"
        );
        assert_eq!(setup.host.shutdown().code(), Some(0));
    }
}

#[test]
fn core_auto_levels_judge_block_error_or_disabled_fall_back_to_human() {
    let cases: [(&str, Option<&str>, &str); 3] = [
        ("auto_inside_policy", Some("block"), "test block"),
        ("unsupervised", Some("error"), "test error"),
        ("auto_inside_policy", None, "Bộ phán xét an toàn đang tắt"),
    ];
    for (autonomy, verdict, marker) in cases {
        let mut setup = Setup::new(
            true,
            autonomy,
            &[],
            vec![
                delete_patch("victim.txt"),
                delete_patch("victim.txt"),
                MockStep::Text("finished".to_string()),
            ],
            &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
            |settings| {
                if verdict.is_none() {
                    settings.safety_judge = Some(SafetyJudgeSettings {
                        enabled: false,
                        ..SafetyJudgeSettings::default()
                    });
                }
            },
        );
        if let Some(verdict) = verdict {
            set_judge(&mut setup.host, verdict);
        }
        let work_id = setup.start_company_work();
        setup.run_eng();
        let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
        assert_eq!(pending.len(), 1, "{autonomy}/{verdict:?}: {pending:?}");
        assert_eq!(
            orch_approval_kinds(&setup.profile),
            vec![("worker".to_string(), "pending".to_string())],
            "{autonomy}/{verdict:?}: human-only fallback must create a kind='worker' row"
        );
        let entry = &pending[0];
        assert_eq!(entry["category"], "delete", "{entry}");
        let run_id = single_run_id(&mut setup.host);
        let body = approval_body(&mut setup.host, &run_id);
        assert!(body.contains("scope: human_only (G7 judge:"), "{body}");
        assert!(body.contains(marker), "{marker} not in {body}");
        assert!(
            permission_audits(&setup.profile).is_empty(),
            "{autonomy}/{verdict:?}: judge fallback must not write an auto audit"
        );
        let decided = decide(&mut setup.host, entry, "allow");
        assert!(decided.get("error").is_none(), "{decided}");
        setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
        let audits = permission_audits(&setup.profile);
        assert_eq!(audits.len(), 1, "{audits:?}");
        assert_eq!(audits[0]["data"]["approver"], "human");
        assert_eq!(audits[0]["data"]["decision"], "allow");
        assert_eq!(setup.host.shutdown().code(), Some(0));
    }
}

#[test]
fn core_auto_levels_never_bypass_human_only_secret_file() {
    for autonomy in ["auto_inside_policy", "unsupervised"] {
        let mut setup = Setup::new(
            true,
            autonomy,
            &[],
            vec![
                MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
                MockStep::Text("finished".to_string()),
            ],
            &[("README.md", "base\n"), (".env", "SECRET_TOKEN=abc123\n")],
            |_| {},
        );
        set_judge(&mut setup.host, "allow");
        let work_id = setup.start_company_work();
        setup.run_eng();
        let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
        assert_eq!(pending.len(), 1, "{autonomy}: {pending:?}");
        let entry = &pending[0];
        assert_eq!(entry["category"], "secret_file", "{entry}");
        let run_id = single_run_id(&mut setup.host);
        let body = approval_body(&mut setup.host, &run_id);
        assert!(body.contains("scope: human_only (secret file)"), "{body}");
        assert!(permission_audits(&setup.profile).is_empty());
        let decided = decide(&mut setup.host, entry, "deny");
        assert!(decided.get("error").is_none(), "{decided}");
        setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
        assert!(
            !setup.worker_requests().contains("SECRET_TOKEN=abc123"),
            "{autonomy}: secret leaked to worker"
        );
        let audits = permission_audits(&setup.profile);
        assert_eq!(audits.len(), 1, "{audits:?}");
        assert_eq!(audits[0]["data"]["approver"], "human");
        assert_eq!(audits[0]["data"]["decision"], "deny");
        assert_eq!(setup.host.shutdown().code(), Some(0));
    }
}

#[test]
fn core_unsupervised_hard_deny_and_outside_workspace_stay_blocked() {
    let mut setup = Setup::new(
        true,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![tool(
                "write_file",
                json!({ "path": "../escape.txt", "content": "escaped" }),
            )]),
            MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "../outside.txt" }))]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(
        pending.len(),
        1,
        "hard deny must not create a row: {pending:?}"
    );
    let entry = &pending[0];
    assert_eq!(entry["category"], "outside_workspace", "{entry}");
    let run_id = single_run_id(&mut setup.host);
    let body = approval_body(&mut setup.host, &run_id);
    assert!(
        body.contains("scope: human_only (outside workspace)"),
        "{body}"
    );
    assert!(
        setup.worker_requests().contains("Bị chặn bởi chính sách"),
        "{}",
        setup.worker_requests()
    );
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "deny");
    assert!(decided.get("error").is_none(), "{decided}");
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    let audits = permission_audits(&setup.profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    assert!(
        !setup
            .profile
            .root()
            .join("worktrees")
            .join("escape.txt")
            .exists()
    );
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn core_unsupervised_auto_mode_block_is_human_only_not_denied() {
    let mut setup = Setup::new(
        true,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![tool(
                "write_file",
                json!({ "path": "startup/evil.bat", "content": "evil" }),
            )]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "outside_workspace", "{entry}");
    let run_id = single_run_id(&mut setup.host);
    let body = approval_body(&mut setup.host, &run_id);
    assert!(
        body.contains("scope: human_only (auto mode block: system_config)"),
        "{body}"
    );
    assert!(
        body.contains("Thay đổi cấu hình hệ thống hoặc tự khởi động."),
        "{body}"
    );
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "deny");
    assert!(decided.get("error").is_none(), "{decided}");
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    let audits = permission_audits(&setup.profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn core_unsupervised_out_of_profile_external_agent_is_human_only() {
    let mut setup = Setup::new(
        true,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({ "task_id": "task_abc", "agent": "acp:nope", "isolation": "worktree" }),
            )]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "external_agent", "{entry}");
    let run_id = single_run_id(&mut setup.host);
    let body = approval_body(&mut setup.host, &run_id);
    assert!(
        body.contains("scope: human_only (external agent)"),
        "{body}"
    );
    assert!(
        body.contains("Lần đầu dùng agent ngoài") || body.contains("chưa được khai báo"),
        "{body}"
    );
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "deny");
    assert!(decided.get("error").is_none(), "{decided}");
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    let audits = permission_audits(&setup.profile);
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// Legacy path (company.orchestration_core=false)
// ---------------------------------------------------------------------------

#[test]
fn legacy_git_guard_blocks_git_commands_and_hook_paths() {
    let mut setup = Setup::new(
        false,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![
                tool(
                    "run_command",
                    json!({ "command": "git commit -m hack", "shell": "cmd" }),
                ),
                tool(
                    "run_command",
                    json!({ "command": "git push origin main", "shell": "cmd" }),
                ),
                tool(
                    "write_file",
                    json!({ "path": ".husky/pre-commit", "content": "hack" }),
                ),
                tool(
                    "run_command",
                    json!({ "command": "echo hack > .git/config", "shell": "cmd" }),
                ),
            ]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    let requests = setup.worker_requests();
    assert!(
        requests.contains("Worker công ty không được chạy `git commit`"),
        "{requests}"
    );
    assert!(
        requests.contains("Worker công ty không được chạy `git push`"),
        "{requests}"
    );
    assert!(
        requests.contains(
            "Worker công ty không được ghi/sửa/xóa tệp dưới đường dẫn bảo vệ hook `.husky`"
        ),
        "{requests}"
    );
    assert!(
        requests.contains(
            "Worker công ty không được ghi/sửa/xóa tệp dưới đường dẫn bảo vệ hook `.git`"
        ),
        "{requests}"
    );
    assert!(approvals(&mut setup.host).is_empty());
    assert!(!setup.repo.path().join(".husky").exists());
    let count = std::process::Command::new("git")
        .creation_flags(0x08000000)
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(setup.repo.path())
        .output()
        .expect("git rev-list");
    assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn legacy_auto_levels_go_through_judge_and_audit() {
    for autonomy in ["auto_inside_policy", "unsupervised"] {
        let mut setup = Setup::new(
            false,
            autonomy,
            &[],
            vec![
                delete_patch("victim.txt"),
                MockStep::Text("finished".to_string()),
            ],
            &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
            |_| {},
        );
        set_judge(&mut setup.host, "allow");
        let work_id = setup.start_company_work();
        setup.run_eng();
        setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
        assert!(
            approvals(&mut setup.host).is_empty(),
            "{autonomy}: auto approval must not park a human row"
        );
        assert!(
            orch_approval_kinds(&setup.profile).is_empty(),
            "{autonomy}: auto approval must not create orch_approvals rows"
        );
        let audits = permission_audits(&setup.profile);
        assert_eq!(audits.len(), 1, "{autonomy}: {audits:?}");
        let data = &audits[0]["data"];
        assert_eq!(data["approver"], format!("policy:{autonomy}"), "{data}");
        assert_eq!(data["decision"], "allow", "{data}");
        assert_eq!(data["scope"], "coordinator", "{data}");
        assert_eq!(data["autonomy"], autonomy, "{data}");
        assert_eq!(data["category"], "delete", "{data}");
        assert_eq!(data["judge"]["verdict"], "allow", "{data}");
        assert!(data["run_id"].is_string(), "{data}");
        assert!(data["schedule_id"].is_string(), "{data}");
        assert_eq!(setup.host.shutdown().code(), Some(0));
    }
}

#[test]
fn legacy_judge_block_falls_back_to_human_approval() {
    let mut setup = Setup::new(
        false,
        "auto_inside_policy",
        &[],
        vec![
            delete_patch("victim.txt"),
            delete_patch("victim.txt"),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "block");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "delete", "{entry}");
    let reason = entry["reason"].as_str().unwrap_or("");
    assert!(reason.contains("G7 judge: test block"), "{entry}");
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "allow");
    assert!(decided.get("error").is_none(), "{decided}");
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    assert!(approvals(&mut setup.host).is_empty());
    assert!(permission_audits(&setup.profile).is_empty());
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn legacy_ask_always_asks_human_for_delete() {
    let mut setup = Setup::new(
        false,
        "ask_always",
        &[],
        vec![
            delete_patch("victim.txt"),
            delete_patch("victim.txt"),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "delete", "{entry}");
    let reason = entry["reason"].as_str().unwrap_or("");
    assert!(reason.contains("ask_always: chỉ người duyệt"), "{entry}");
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "allow");
    assert!(decided.get("error").is_none(), "{decided}");
    setup.wait_work_state(&work_id, "review", Duration::from_secs(60));
    assert!(permission_audits(&setup.profile).is_empty());
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn legacy_unsupervised_human_only_and_hard_deny_stay_blocked() {
    let mut setup = Setup::new(
        false,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![tool(
                "write_file",
                json!({ "path": "../escape.txt", "content": "escaped" }),
            )]),
            MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), (".env", "SECRET_TOKEN=abc123\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(
        pending.len(),
        1,
        "hard deny must not create a row: {pending:?}"
    );
    let entry = &pending[0];
    assert_eq!(entry["category"], "secret_file", "{entry}");
    assert!(
        setup.worker_requests().contains("Bị chặn bởi chính sách"),
        "{}",
        setup.worker_requests()
    );
    assert!(!setup.worker_requests().contains("SECRET_TOKEN=abc123"));
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "deny");
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(decided["result"]["state"], "cancelled", "{decided}");
    assert!(approvals(&mut setup.host).is_empty());
    assert!(
        !setup
            .profile
            .root()
            .join("worktrees")
            .join("escape.txt")
            .exists()
    );
    let tasks = company_tasks(&mut setup.host);
    let work = tasks.iter().find(|task| task["id"] == work_id.as_str());
    assert!(
        work.is_some_and(|task| task["state"] == "ready"),
        "{tasks:?}"
    );
    assert_eq!(setup.host.shutdown().code(), Some(0));
}

#[test]
fn legacy_unsupervised_auto_mode_block_is_human_only_not_denied() {
    let mut setup = Setup::new(
        false,
        "unsupervised",
        &[],
        vec![
            MockStep::ToolCalls(vec![tool(
                "write_file",
                json!({ "path": "startup/evil.bat", "content": "evil" }),
            )]),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n")],
        |_| {},
    );
    set_judge(&mut setup.host, "allow");
    let _work_id = setup.start_company_work();
    setup.run_eng();
    let pending = wait_approval(&mut setup.host, Duration::from_secs(60));
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "outside_workspace", "{entry}");
    let reason = entry["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("Thay đổi cấu hình hệ thống hoặc tự khởi động."),
        "{entry}"
    );
    assert!(permission_audits(&setup.profile).is_empty());
    let decided = decide(&mut setup.host, entry, "deny");
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(decided["result"]["state"], "cancelled", "{decided}");
    assert_eq!(setup.host.shutdown().code(), Some(0));
}
