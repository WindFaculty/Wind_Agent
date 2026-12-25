//! Company worker GitGuard + autonomy policy (DES-ORCH-020)
//! through the in-process host and API v4 with mock providers.

use crate::common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool};
use serde_json::{Value, json};
use windagent_company_api::CompanySettings;
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope, SafetyJudgeSettings};
use windagent_rpc::{MAX_FRAME_BYTES, frame};
use windagent_runtime_host::{base::paths::HostPaths, state::HostState, v4::Host};
use windagent_setting_api::{
    BackgroundSettings, HostPermissionMode, HostSettings, OrchestrationSettings,
};
use windagent_testkit::git_repo;
use windagent_types::{ModelId, ModelRef, Profile, ProviderId, SafeU64};
use windagent_vm_api::SessionExecution;

/// Serialises tests in this binary because `set_test_safety_verdict` and
/// test env flags are process-global.
static POLICY_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct SafetyVerdictReset;

impl Drop for SafetyVerdictReset {
    fn drop(&mut self) {
        let _ = windagent_runtime_host::safety::set_test_safety_verdict(None);
    }
}

/// Drops `MockProvider` on a plain OS thread so its blocking runtime teardown
/// never panics inside a Tokio runtime.
struct Mocks(Option<MockProvider>);

impl Mocks {
    fn start(steps: Vec<MockStep>) -> Self {
        Self(Some(MockProvider::start(steps)))
    }

    fn get(&self) -> &MockProvider {
        self.0.as_ref().expect("mock provider")
    }
}

impl Drop for Mocks {
    fn drop(&mut self) {
        if let Some(mock) = self.0.take() {
            let _ = std::thread::spawn(move || drop(mock)).join();
        }
    }
}

fn typed_model_ref(provider: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(provider),
    }
}

fn write_settings(profile: &ProfileFixture, mutate: impl FnOnce(&mut HostSettings)) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.default_execution = Some(SessionExecution::Host);
    settings.host_permission_mode = Some(HostPermissionMode::Ask);
    settings.enabled_paid_models = vec![
        typed_model_ref("mock-ceo"),
        typed_model_ref("mock-eng"),
        typed_model_ref("mock-reviewer"),
    ];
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

struct InProcessV4 {
    state: Arc<HostState>,
    host: Arc<Host>,
    read: tokio::io::ReadHalf<tokio::io::DuplexStream>,
    write: Option<tokio::io::WriteHalf<tokio::io::DuplexStream>>,
    serve_task: Option<tokio::task::JoinHandle<()>>,
    next_id: u64,
}

impl InProcessV4 {
    async fn open(profile: &ProfileFixture) -> Self {
        // SAFETY: callers hold POLICY_TEST_LOCK so no concurrent env access occurs.
        unsafe {
            std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory");
            std::env::set_var("WINDAGENT_TEST_OLLAMA_BASE", "http://127.0.0.1:1");
            std::env::set_var("WINDAGENT_TEST_DISABLE_GPU_PROBE", "1");
        }
        let root = profile.root();
        let paths = HostPaths::new(
            Profile::Dev,
            root.join("config"),
            root.join("data"),
            root.join("logs"),
        )
        .expect("host paths");
        let state = HostState::new(paths).expect("host state");
        let host = Arc::new(Host::start(Arc::clone(&state)).expect("v4 host"));
        state.wait_journals().await;
        let _ = state.index.access().await.expect("index ready");

        let (client_io, server_io) = tokio::io::duplex(256 * 1024);
        let (read, write) = tokio::io::split(client_io);
        let (server_read, server_write) = tokio::io::split(server_io);
        let host_for_serve = Arc::clone(&host);
        let serve_task = tokio::spawn(async move {
            let _ = host_for_serve.serve(server_read, server_write).await;
        });

        let mut client = Self {
            state,
            host,
            read,
            write: Some(write),
            serve_task: Some(serve_task),
            next_id: 1,
        };
        client
            .call(
                "system.handshake",
                json!({ "api_version": 4, "client": { "name": "test", "version": "1" } }),
            )
            .await;
        client
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
            "request_id": format!("cwp-{id}"),
        });
        let bytes = serde_json::to_vec(&request).expect("encode request");
        frame::write(self.write.as_mut().expect("client open"), &bytes)
            .await
            .expect("write frame");
        loop {
            let body = frame::read(&mut self.read, MAX_FRAME_BYTES)
                .await
                .expect("read frame")
                .expect("host closed before reply");
            let mut reply: Value = serde_json::from_slice(&body).expect("decode reply");
            if reply.get("id").and_then(Value::as_u64) == Some(id) {
                assert!(reply.get("error").is_none(), "{method}: {reply}");
                return reply["result"].take();
            }
        }
    }

    async fn close(mut self) {
        drop(self.write.take());
        if let Some(task) = self.serve_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
        }
        self.host.shutdown().await;
    }
}

fn model_ref(provider: &str) -> Value {
    json!({ "provider_id": provider, "model_id": provider })
}

#[allow(clippy::too_many_arguments)]
fn employee_spec(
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
    let mut spec = json!({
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
    });
    if let Some(manager) = reports_to {
        spec["reports_to"] = json!(manager);
    }
    spec
}

async fn seed_org(client: &mut InProcessV4, eng_autonomy: &str, eng_acp: &[&str]) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        client
            .call(
                "company.org.upsert",
                json!({ "department_id": id, "spec": { "name": name, "enabled": true } }),
            )
            .await;
    }
    let employees = [
        (
            "ceo",
            employee_spec(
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
        ),
        (
            "eng-1",
            employee_spec(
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
        ),
        (
            "reviewer",
            employee_spec(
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
        ),
    ];
    for (id, spec) in employees {
        client
            .call(
                "company.employee.upsert",
                json!({ "employee_id": id, "spec": spec }),
            )
            .await;
    }
}

async fn company_tasks(client: &mut InProcessV4) -> Vec<Value> {
    let res = client.call("company.task.list", json!({})).await;
    res["items"].as_array().cloned().unwrap_or_default()
}

fn schedule_for(state: &HostState, employee_id: &str) -> String {
    state
        .work
        .schedules()
        .list(None)
        .expect("list schedules")
        .into_iter()
        .find(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .is_some_and(|id| id.as_str() == employee_id)
        })
        .map(|schedule| schedule.id.as_str().to_string())
        .unwrap_or_else(|| panic!("schedule for {employee_id} not found"))
}

async fn approvals(client: &mut InProcessV4) -> Vec<Value> {
    let res = client
        .call("approval.list", json!({ "state": "pending" }))
        .await;
    res["items"].as_array().cloned().unwrap_or_default()
}

fn orch_approval_kinds(profile: &ProfileFixture) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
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

async fn single_run_id(client: &mut InProcessV4) -> String {
    let runs = client.call("orchestration.run.list", json!({})).await;
    let runs = runs["items"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["run_id"].as_str().expect("run id").to_string()
}

async fn approval_body(client: &mut InProcessV4, run_id: &str) -> String {
    let res = client
        .call("orchestration.message.list", json!({ "run_id": run_id }))
        .await;
    res["items"]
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
    let dir = profile.root().join("data-v4").join("audit");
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

async fn permission_audits(setup: &Setup) -> Vec<Value> {
    let _ = setup.client.state.audit.flush().await;
    audit_records(&setup.profile)
        .into_iter()
        .filter(|record| record["kind"] == "permission")
        .collect()
}

fn set_judge(verdict: Option<&str>) {
    windagent_runtime_host::safety::set_test_safety_verdict(verdict)
        .expect("set test safety verdict");
}

fn delete_patch(path: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "apply_patch",
        json!({ "patch": format!("*** Begin Patch\n*** Delete File: {path}\n*** End Patch") }),
    )])
}

struct Setup {
    profile: ProfileFixture,
    client: InProcessV4,
    _ceo: Mocks,
    worker: Mocks,
    _reviewer: Mocks,
    ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>>,
    repo: tempfile::TempDir,
}

impl Setup {
    async fn new(
        eng_autonomy: &str,
        eng_acp: &[&str],
        worker_steps: Vec<MockStep>,
        repo_files: &[(&str, &str)],
        mutate: impl FnOnce(&mut HostSettings),
    ) -> Self {
        let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
        let ceo = Mocks::start(vec![
            MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
            MockStep::Text("plan written".to_string()),
        ]);
        let worker = Mocks::start(worker_steps);
        let reviewer = Mocks::start(vec![]);
        let profile = ProfileFixture::new();
        profile.write_catalog_no_auth(&[
            ("mock-ceo".to_string(), ceo.get().port),
            ("mock-eng".to_string(), worker.get().port),
            ("mock-reviewer".to_string(), reviewer.get().port),
        ]);
        write_settings(&profile, mutate);
        let repo = git_repo(repo_files);
        let mut client = InProcessV4::open(&profile).await;
        client
            .call(
                "workspace.open",
                json!({ "path": repo.path().to_string_lossy() }),
            )
            .await;
        seed_org(&mut client, eng_autonomy, eng_acp).await;
        Self {
            profile,
            client,
            _ceo: ceo,
            worker,
            _reviewer: reviewer,
            ceo_calls,
            repo,
        }
    }

    async fn start_company_work(&mut self) -> String {
        let started = self
            .client
            .call(
                "company.start",
                json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
            )
            .await;
        let goal_id = started["goal_id"].as_str().expect("goal id").to_string();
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
        let deadline = Instant::now() + Duration::from_secs(60);
        let work = loop {
            let tasks = company_tasks(&mut self.client).await;
            if let Some(task) = tasks
                .into_iter()
                .find(|task| task["title"] == "Build it" && task["state"] == "ready")
            {
                break task;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for ceo plan work task"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(work["kind"], "work");
        assert_eq!(work["assignee"], "eng-1");
        work["task_id"].as_str().unwrap().to_string()
    }

    async fn run_eng(&mut self) {
        let schedule = schedule_for(&self.client.state, "eng-1");
        self.client
            .call("schedule.run_now", json!({ "schedule_id": schedule }))
            .await;
    }

    async fn wait_work_state(&mut self, work_id: &str, state: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let tasks = company_tasks(&mut self.client).await;
            if tasks
                .iter()
                .any(|task| task["task_id"] == work_id && task["state"] == state)
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {work_id} to reach {state}: {tasks:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn worker_requests(&self) -> String {
        self.worker
            .get()
            .requests()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    async fn shutdown(self) {
        self.client.close().await;
    }
}

async fn decide(client: &mut InProcessV4, entry: &Value, decision: &str) {
    client
        .call(
            "approval.decide",
            json!({
                "approval_id": entry["approval_id"],
                "decision": decision,
            }),
        )
        .await;
}

async fn wait_approval(client: &mut InProcessV4, timeout: Duration) -> Vec<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let list = approvals(client).await;
        if !list.is_empty() {
            return list;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for pending approval"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// Workers
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn git_guard_blocks_git_commands_and_hook_paths() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    let mut setup = Setup::new(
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
    )
    .await;
    set_judge(Some("allow"));
    let work_id = setup.start_company_work().await;
    setup.run_eng().await;
    setup
        .wait_work_state(&work_id, "review", Duration::from_secs(60))
        .await;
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
    assert!(approvals(&mut setup.client).await.is_empty());
    assert!(permission_audits(&setup).await.is_empty());
    assert!(!setup.repo.path().join(".husky").exists());
    let count = std::process::Command::new("git")
        .creation_flags(0x08000000)
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(setup.repo.path())
        .output()
        .expect("git rev-list");
    assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
    setup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_always_asks_human_for_delete_even_with_judge_allow() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    let mut setup = Setup::new(
        "ask_always",
        &[],
        vec![
            delete_patch("victim.txt"),
            delete_patch("victim.txt"),
            MockStep::Text("finished".to_string()),
        ],
        &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
        |_| {},
    )
    .await;
    set_judge(Some("allow"));
    let work_id = setup.start_company_work().await;
    setup.run_eng().await;
    let pending = wait_approval(&mut setup.client, Duration::from_secs(60)).await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "delete", "{entry}");
    let run_id = single_run_id(&mut setup.client).await;
    let body = approval_body(&mut setup.client, &run_id).await;
    assert!(
        body.contains("scope: human_only (ask_always: chỉ người duyệt)"),
        "{body}"
    );
    assert!(permission_audits(&setup).await.is_empty());
    decide(&mut setup.client, entry, "allow").await;
    setup
        .wait_work_state(&work_id, "review", Duration::from_secs(60))
        .await;
    assert!(approvals(&mut setup.client).await.is_empty());
    let audits = permission_audits(&setup).await;
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "allow");
    assert_eq!(audits[0]["data"]["scope"], "human_only");
    setup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_levels_go_through_judge_and_audit() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    for autonomy in ["auto_inside_policy", "unsupervised"] {
        let mut setup = Setup::new(
            autonomy,
            &[],
            vec![
                delete_patch("victim.txt"),
                MockStep::Text("finished".to_string()),
            ],
            &[("README.md", "base\n"), ("victim.txt", "delete me\n")],
            |_| {},
        )
        .await;
        set_judge(Some("allow"));
        let work_id = setup.start_company_work().await;
        setup.run_eng().await;
        setup
            .wait_work_state(&work_id, "review", Duration::from_secs(60))
            .await;
        assert!(
            approvals(&mut setup.client).await.is_empty(),
            "{autonomy}: auto approval must not park a human row"
        );
        assert!(
            orch_approval_kinds(&setup.profile).is_empty(),
            "{autonomy}: auto approval must not create orch_approvals rows"
        );
        let audits = permission_audits(&setup).await;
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
        setup.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_levels_judge_block_error_or_disabled_fall_back_to_human() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    let cases: [(&str, Option<&str>, &str); 3] = [
        ("auto_inside_policy", Some("block"), "test block"),
        ("unsupervised", Some("error"), "test error"),
        ("auto_inside_policy", None, "Bộ phán xét an toàn đang tắt"),
    ];
    for (autonomy, verdict, marker) in cases {
        set_judge(verdict);
        let mut setup = Setup::new(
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
        )
        .await;
        let work_id = setup.start_company_work().await;
        setup.run_eng().await;
        let pending = wait_approval(&mut setup.client, Duration::from_secs(60)).await;
        assert_eq!(pending.len(), 1, "{autonomy}/{verdict:?}: {pending:?}");
        assert_eq!(
            orch_approval_kinds(&setup.profile),
            vec![("worker".to_string(), "pending".to_string())],
            "{autonomy}/{verdict:?}: human-only fallback must create a kind='worker' row"
        );
        let entry = &pending[0];
        assert_eq!(entry["category"], "delete", "{entry}");
        let run_id = single_run_id(&mut setup.client).await;
        let body = approval_body(&mut setup.client, &run_id).await;
        assert!(body.contains("scope: human_only (G7 judge:"), "{body}");
        assert!(body.contains(marker), "{marker} not in {body}");
        assert!(
            permission_audits(&setup).await.is_empty(),
            "{autonomy}/{verdict:?}: judge fallback must not write an auto audit"
        );
        decide(&mut setup.client, entry, "allow").await;
        setup
            .wait_work_state(&work_id, "review", Duration::from_secs(60))
            .await;
        let audits = permission_audits(&setup).await;
        assert_eq!(audits.len(), 1, "{audits:?}");
        assert_eq!(audits[0]["data"]["approver"], "human");
        assert_eq!(audits[0]["data"]["decision"], "allow");
        setup.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_levels_never_bypass_human_only_secret_file() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    for autonomy in ["auto_inside_policy", "unsupervised"] {
        let mut setup = Setup::new(
            autonomy,
            &[],
            vec![
                MockStep::ToolCalls(vec![tool("read_file", json!({ "path": ".env" }))]),
                MockStep::Text("finished".to_string()),
            ],
            &[("README.md", "base\n"), (".env", "SECRET_TOKEN=abc123\n")],
            |_| {},
        )
        .await;
        set_judge(Some("allow"));
        let work_id = setup.start_company_work().await;
        setup.run_eng().await;
        let pending = wait_approval(&mut setup.client, Duration::from_secs(60)).await;
        assert_eq!(pending.len(), 1, "{autonomy}: {pending:?}");
        let entry = &pending[0];
        assert_eq!(entry["category"], "secret_file", "{entry}");
        let run_id = single_run_id(&mut setup.client).await;
        let body = approval_body(&mut setup.client, &run_id).await;
        assert!(body.contains("scope: human_only (secret file)"), "{body}");
        assert!(permission_audits(&setup).await.is_empty());
        decide(&mut setup.client, entry, "deny").await;
        setup
            .wait_work_state(&work_id, "review", Duration::from_secs(60))
            .await;
        assert!(
            !setup.worker_requests().contains("SECRET_TOKEN=abc123"),
            "{autonomy}: secret leaked to worker"
        );
        let audits = permission_audits(&setup).await;
        assert_eq!(audits.len(), 1, "{audits:?}");
        assert_eq!(audits[0]["data"]["approver"], "human");
        assert_eq!(audits[0]["data"]["decision"], "deny");
        setup.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupervised_hard_deny_and_outside_workspace_stay_blocked() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    let mut setup = Setup::new(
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
    )
    .await;
    set_judge(Some("allow"));
    let work_id = setup.start_company_work().await;
    setup.run_eng().await;
    let pending = wait_approval(&mut setup.client, Duration::from_secs(60)).await;
    assert_eq!(
        pending.len(),
        1,
        "hard deny must not create a row: {pending:?}"
    );
    let entry = &pending[0];
    assert_eq!(entry["category"], "outside_workspace", "{entry}");
    let run_id = single_run_id(&mut setup.client).await;
    let body = approval_body(&mut setup.client, &run_id).await;
    assert!(
        body.contains("scope: human_only (outside workspace)"),
        "{body}"
    );
    assert!(
        setup.worker_requests().contains("Bị chặn bởi chính sách"),
        "{}",
        setup.worker_requests()
    );
    assert!(permission_audits(&setup).await.is_empty());
    decide(&mut setup.client, entry, "deny").await;
    setup
        .wait_work_state(&work_id, "review", Duration::from_secs(60))
        .await;
    let audits = permission_audits(&setup).await;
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
    setup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupervised_auto_mode_block_is_human_only_not_denied() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    let mut setup = Setup::new(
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
    )
    .await;
    set_judge(Some("allow"));
    let work_id = setup.start_company_work().await;
    setup.run_eng().await;
    let pending = wait_approval(&mut setup.client, Duration::from_secs(60)).await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "outside_workspace", "{entry}");
    let run_id = single_run_id(&mut setup.client).await;
    let body = approval_body(&mut setup.client, &run_id).await;
    assert!(
        body.contains("scope: human_only (auto mode block: system_config)"),
        "{body}"
    );
    assert!(
        body.contains("Thay đổi cấu hình hệ thống hoặc tự khởi động."),
        "{body}"
    );
    assert!(permission_audits(&setup).await.is_empty());
    decide(&mut setup.client, entry, "deny").await;
    setup
        .wait_work_state(&work_id, "review", Duration::from_secs(60))
        .await;
    let audits = permission_audits(&setup).await;
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    setup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupervised_out_of_profile_external_agent_is_human_only() {
    let _lock = POLICY_TEST_LOCK.lock().await;
    let _reset = SafetyVerdictReset;
    let mut setup = Setup::new(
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
    )
    .await;
    set_judge(Some("allow"));
    let work_id = setup.start_company_work().await;
    setup.run_eng().await;
    let pending = wait_approval(&mut setup.client, Duration::from_secs(60)).await;
    assert_eq!(pending.len(), 1, "{pending:?}");
    let entry = &pending[0];
    assert_eq!(entry["category"], "external_agent", "{entry}");
    let run_id = single_run_id(&mut setup.client).await;
    let body = approval_body(&mut setup.client, &run_id).await;
    assert!(
        body.contains("scope: human_only (external agent)"),
        "{body}"
    );
    assert!(
        body.contains("Lần đầu dùng agent ngoài") || body.contains("chưa được khai báo"),
        "{body}"
    );
    assert!(permission_audits(&setup).await.is_empty());
    decide(&mut setup.client, entry, "deny").await;
    setup
        .wait_work_state(&work_id, "review", Duration::from_secs(60))
        .await;
    let audits = permission_audits(&setup).await;
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert_eq!(audits[0]["data"]["approver"], "human");
    assert_eq!(audits[0]["data"]["decision"], "deny");
    setup.shutdown().await;
}
