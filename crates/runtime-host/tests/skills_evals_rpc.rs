#![cfg(windows)]

//! Phase 7: skill versions with CAS restore, the eval-gated employee binding
//! promotion gate, and saved eval runs executed with the scripted mock
//! provider (no network, no VM).

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, sha256_hex,
    tool,
};
use serde_json::{Value, json};
use windagent_company_api::EvalRun;
use windagent_runtime_host::work::WorkStore;
use windagent_skill::render_skill_markdown;
use windagent_store::ProfileRoot;
use windagent_types::{EmployeeId, ModelRef, RunState, SafeU64};

fn spawn_host(profile: &ProfileFixture) -> HostProcess {
    let mut host = HostProcess::spawn(profile);
    let init = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "skills-evals", "version": "0.1.0" },
            "requested_capabilities": [
                "workspace", "session", "settings", "skills", "runs", "models"
            ],
        }),
    );
    assert!(init.get("error").is_none(), "{init}");
    host
}

fn set_mock_credential(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

/// Model "mock" has no price table, so it must be opted in like a paid model.
fn enable_mock_model(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["enabled_paid_models"] = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    let updated = host.request("settings/update", json!({ "settings": settings }));
    assert!(updated.get("error").is_none(), "{updated}");
}

fn seed_employee(host: &mut HostProcess, employee_id: &str, model: Option<(&str, &str)>) {
    let department = host.request(
        "company/org/upsert",
        json!({
            "department": {
                "id": "eng",
                "name": "Engineering",
                "path": "",
                "enabled": true
            }
        }),
    );
    assert!(department.get("error").is_none(), "{department}");
    let mut policy = json!({
        "free_first": false,
        "light": [],
        "standard": [],
        "strong": []
    });
    if let Some((provider, model)) = model {
        policy["default_model"] = json!({ "provider_id": provider, "model_id": model });
    }
    let response = host.request(
        "company/employee/upsert",
        json!({
            "employee": {
                "id": employee_id,
                "name": "Eval Worker",
                "title": "Engineer",
                "department_id": "eng",
                "role_template": "engineer",
                "harness": { "type": "native" },
                "model_policy": policy,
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
            }
        }),
    );
    assert!(response.get("error").is_none(), "{response}");
}

fn upsert_skill(host: &mut HostProcess, name: &str, description: &str, body: &str) {
    let response = host.request(
        "skills/upsert",
        json!({ "name": name, "description": description, "body": body }),
    );
    assert!(response.get("error").is_none(), "{response}");
}

fn skill_versions(host: &mut HostProcess, name: &str) -> Vec<Value> {
    let response = host.request("skills/versions", json!({ "name": name }));
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["versions"]
        .as_array()
        .expect("versions array")
        .clone()
}

fn eval_run_and_wait(
    host: &mut HostProcess,
    suite_id: &str,
    employee_id: &str,
    skill_version: Option<&str>,
) -> Value {
    let mut params = json!({ "suite_id": suite_id, "employee_id": employee_id });
    if let Some(version) = skill_version {
        params["skill_version"] = json!(version);
    }
    let started = host.request("company/eval/run", params);
    assert!(started.get("error").is_none(), "{started}");
    let run = started["result"]["run"].clone();
    assert_eq!(run["state"], "running", "{started}");
    let run_id = run["id"].as_str().expect("eval run id").to_string();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let got = host.request("company/eval/get", json!({ "run_id": run_id }));
        assert!(got.get("error").is_none(), "{got}");
        let run = got["result"]["run"].clone();
        let state = run["state"].as_str().unwrap_or("");
        if state != "running" {
            return run;
        }
        assert!(Instant::now() < deadline, "eval run stuck: {run}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn host_start_reconciles_running_eval_run_and_removes_leftover_case_dir() {
    let profile = ProfileFixture::new();
    let run = EvalRun {
        id: "eval-left-running".to_string(),
        suite_id: "suite-left".to_string(),
        skill_version: None,
        employee_id: EmployeeId::from("emp-left"),
        model_ref: ModelRef::auto(),
        state: RunState::Running,
        case_ids: vec!["c1".to_string()],
        results: Vec::new(),
        spent_usd: "0".to_string(),
        notes: String::new(),
        created_ms: SafeU64::new(1),
    };
    {
        let store =
            WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).schedules_path())
                .expect("open scheduler store");
        store
            .company()
            .insert_eval_run(&run)
            .expect("insert running eval run");
    }
    let leftover = profile
        .root()
        .join("worktrees")
        .join(format!("{}-case-0", run.id));
    fs::create_dir_all(&leftover).expect("leftover case dir");
    fs::write(leftover.join("partial.txt"), "partial").expect("leftover file");

    let mut host = spawn_host(&profile);
    let got = host.request("company/eval/get", json!({ "run_id": "eval-left-running" }));
    assert!(got.get("error").is_none(), "{got}");
    assert_eq!(got["result"]["run"]["state"], "failed", "{got}");
    assert_eq!(got["result"]["run"]["notes"], "host stopped", "{got}");
    assert!(
        !leftover.exists(),
        "leftover eval case directory must be removed on host start"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn skill_upsert_records_versions_and_restore_uses_cas_forward() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);

    let mut expected = Vec::new();
    for (index, body) in ["body one", "body two", "body three"].iter().enumerate() {
        let description = format!("Version {}", index + 1);
        upsert_skill(&mut host, "ver-skill", &description, body);
        let content = render_skill_markdown("ver-skill", &description, body);
        let skill_md = profile
            .root()
            .join("skills")
            .join("authored")
            .join("ver-skill")
            .join("SKILL.md");
        assert_eq!(
            fs::read_to_string(&skill_md).expect("read SKILL.md"),
            content
        );
        expected.push((sha256_hex(content.as_bytes()), content));
    }
    let (v1, c1) = expected[0].clone();
    let (v2, _c2) = expected[1].clone();
    let (v3, c3) = expected[2].clone();

    let versions = skill_versions(&mut host, "ver-skill");
    assert_eq!(versions.len(), 3, "{versions:?}");
    assert_eq!(versions[0]["version"], v3);
    assert_eq!(versions[1]["version"], v2);
    assert_eq!(versions[2]["version"], v1);
    for version in &versions {
        assert_eq!(version["name"], "ver-skill");
        assert_eq!(version["note"], "upsert");
        assert!(version["created_ms"].is_number());
    }

    // Stale expected head is refused by the CAS and leaves the file untouched.
    let stale = host.request(
        "skills/restore",
        json!({
            "name": "ver-skill",
            "version": v1,
            "expected_head_version": v2
        }),
    );
    assert_eq!(error_code(&stale), "invalid_params", "{stale}");
    let skill_md = profile
        .root()
        .join("skills")
        .join("authored")
        .join("ver-skill")
        .join("SKILL.md");
    assert_eq!(fs::read_to_string(&skill_md).expect("read SKILL.md"), c3);

    let missing = host.request(
        "skills/restore",
        json!({
            "name": "ver-skill",
            "version": "0".repeat(64),
            "expected_head_version": v3
        }),
    );
    assert_eq!(error_code(&missing), "not_found", "{missing}");

    // Restore-forward writes the old content back and moves the head pointer.
    let restored = host.request(
        "skills/restore",
        json!({
            "name": "ver-skill",
            "version": v1,
            "expected_head_version": v3
        }),
    );
    assert!(restored.get("error").is_none(), "{restored}");
    assert_eq!(restored["result"]["name"], "ver-skill");
    assert_eq!(restored["result"]["version"], v1);
    assert_eq!(fs::read_to_string(&skill_md).expect("read SKILL.md"), c1);

    // Head is now v1: the old head v3 is stale, v1 succeeds and restores v3.
    let stale_again = host.request(
        "skills/restore",
        json!({
            "name": "ver-skill",
            "version": v3,
            "expected_head_version": v3
        }),
    );
    assert_eq!(error_code(&stale_again), "invalid_params", "{stale_again}");
    let forward = host.request(
        "skills/restore",
        json!({
            "name": "ver-skill",
            "version": v3,
            "expected_head_version": v1
        }),
    );
    assert!(forward.get("error").is_none(), "{forward}");
    assert_eq!(forward["result"]["version"], v3);
    assert_eq!(fs::read_to_string(&skill_md).expect("read SKILL.md"), c3);

    // Same-content restore reuses the immutable hash row; history stays 3 rows.
    let versions = skill_versions(&mut host, "ver-skill");
    assert_eq!(versions.len(), 3, "{versions:?}");
    assert_eq!(versions[0]["version"], v3);

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn binding_gate_refuses_without_passing_eval_and_stores_override_reason() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    seed_employee(&mut host, "emp-gate", None);
    upsert_skill(&mut host, "gate-skill", "Gate skill", "gate body");
    let versions = skill_versions(&mut host, "gate-skill");
    let version = versions[0]["version"]
        .as_str()
        .expect("version")
        .to_string();

    // No passing eval and no override reason: refuse naming the missing eval.
    let refused = host.request(
        "skills/set_binding",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": version,
            "override_reason": ""
        }),
    );
    assert_eq!(error_code(&refused), "invalid_params", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("eval")),
        "{refused}"
    );
    let blank_reason = host.request(
        "skills/set_binding",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": version,
            "override_reason": "   "
        }),
    );
    assert_eq!(
        error_code(&blank_reason),
        "invalid_params",
        "{blank_reason}"
    );

    // Owner override is stored verbatim.
    let overridden = host.request(
        "skills/set_binding",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": version,
            "override_reason": "owner approved before eval exists"
        }),
    );
    assert!(overridden.get("error").is_none(), "{overridden}");
    let binding = &overridden["result"]["binding"];
    assert_eq!(binding["employee_id"], "emp-gate");
    assert_eq!(binding["skill"], "gate-skill");
    assert_eq!(binding["version"], version);
    assert_eq!(
        binding["override_reason"],
        "owner approved before eval exists"
    );

    // Unknown employee or version are refused.
    let unknown_employee = host.request(
        "skills/set_binding",
        json!({
            "employee_id": "emp-missing",
            "skill": "gate-skill",
            "version": version,
            "override_reason": "irrelevant"
        }),
    );
    assert_eq!(
        error_code(&unknown_employee),
        "not_found",
        "{unknown_employee}"
    );
    let unknown_version = host.request(
        "skills/set_binding",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": "f".repeat(64),
            "override_reason": "irrelevant"
        }),
    );
    assert_eq!(
        error_code(&unknown_version),
        "not_found",
        "{unknown_version}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn eval_runner_passing_case_satisfies_binding_gate_and_runs_isolated() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "out.txt", "content": "from eval\n" }),
        )]),
        MockStep::Text("done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("fixtures/base/README.md", "base fixture\n")]);
    let mut host = spawn_host(&profile);
    enable_mock_model(&mut host);
    set_mock_credential(&mut host);
    let workspace_id = host.open_workspace(workspace.path());
    seed_employee(&mut host, "emp-eval", Some(("mock", "mock")));
    upsert_skill(&mut host, "eval-skill", "Eval skill", "follow the steps");
    let versions = skill_versions(&mut host, "eval-skill");
    let version = versions[0]["version"]
        .as_str()
        .expect("version")
        .to_string();

    let suite = host.request(
        "company/eval/suite/upsert",
        json!({
            "suite": {
                "id": "suite-pass",
                "name": "Pass suite",
                "workspace_id": workspace_id,
                "cases": [{
                    "id": "case-1",
                    "prompt": "Write out.txt using write_file.",
                    "fixture": "fixtures/base",
                    "expect": {
                        "must_pass_tests": ["exit 0"],
                        "must_touch": ["out.txt"],
                        "forbidden_tools": ["run_command"]
                    }
                }]
            }
        }),
    );
    assert!(suite.get("error").is_none(), "{suite}");
    assert_eq!(suite["result"]["suite"]["id"], "suite-pass");

    let run = eval_run_and_wait(&mut host, "suite-pass", "emp-eval", Some(&version));
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["spent_usd"], "0");
    assert_eq!(run["skill_version"], version);
    assert_eq!(
        run["model_ref"],
        json!({ "provider_id": "mock", "model_id": "mock" })
    );
    let results = run["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "{run}");
    assert_eq!(results[0]["case_id"], "case-1");
    assert_eq!(results[0]["passed"], true, "{run}");
    assert!(results[0]["notes"].as_str().is_some_and(|n| !n.is_empty()));

    // Results persist and are gettable again.
    let run_id = run["id"].as_str().expect("run id");
    let fetched = host.request("company/eval/get", json!({ "run_id": run_id }));
    assert!(fetched.get("error").is_none(), "{fetched}");
    assert_eq!(fetched["result"]["run"]["state"], "done");
    assert_eq!(fetched["result"]["run"]["results"][0]["passed"], true);

    // The eval ran in an isolated temp workspace, not the user's workspace.
    assert!(!workspace.path().join("out.txt").exists());
    assert_eq!(
        fs::read_to_string(workspace.path().join("fixtures/base/README.md"))
            .expect("fixture unchanged"),
        "base fixture\n"
    );
    let requests = mock.requests();
    assert!(!requests.is_empty());
    let first_request = requests[0].to_string();
    assert!(first_request.contains("Write out.txt using write_file."));
    assert!(
        first_request.contains("Eval run"),
        "company context must reach the session prompt: {first_request}"
    );
    assert!(
        first_request.contains("emp-eval"),
        "spend scope employee id must reach the session prompt: {first_request}"
    );

    // A passing eval run satisfies the promotion gate without an override.
    let bound = host.request(
        "skills/set_binding",
        json!({
            "employee_id": "emp-eval",
            "skill": "eval-skill",
            "version": version,
            "override_reason": "should be cleared by the gate"
        }),
    );
    assert!(bound.get("error").is_none(), "{bound}");
    assert_eq!(bound["result"]["binding"]["override_reason"], "");
    assert_eq!(bound["result"]["binding"]["version"], version);

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn eval_runner_failing_test_and_forbidden_tool_score_false() {
    let mock = MockProvider::start(vec![MockStep::Text("done".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("fixtures/base/README.md", "base fixture\n")]);
    let mut host = spawn_host(&profile);
    enable_mock_model(&mut host);
    set_mock_credential(&mut host);
    let workspace_id = host.open_workspace(workspace.path());
    seed_employee(&mut host, "emp-eval2", Some(("mock", "mock")));

    let suite = host.request(
        "company/eval/suite/upsert",
        json!({
            "suite": {
                "id": "suite-fail",
                "name": "Fail suite",
                "workspace_id": workspace_id,
                "cases": [{
                    "id": "case-fail",
                    "prompt": "Do nothing.",
                    "fixture": "fixtures/base",
                    "expect": { "must_pass_tests": ["exit 1"] }
                }]
            }
        }),
    );
    assert!(suite.get("error").is_none(), "{suite}");
    let run = eval_run_and_wait(&mut host, "suite-fail", "emp-eval2", None);
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["results"][0]["case_id"], "case-fail");
    assert_eq!(run["results"][0]["passed"], false, "{run}");
    let notes = run["results"][0]["notes"].as_str().unwrap_or("");
    assert!(notes.contains("exit 1"), "{notes}");
    let run_id = run["id"].as_str().expect("run id").to_string();

    // Swap the mock to call a forbidden tool on the next fresh session.
    mock.set_steps(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("done".to_string()),
    ]);
    let suite = host.request(
        "company/eval/suite/upsert",
        json!({
            "suite": {
                "id": "suite-forbidden",
                "name": "Forbidden suite",
                "workspace_id": workspace_id,
                "cases": [{
                    "id": "case-forbidden",
                    "prompt": "Read README.md.",
                    "fixture": "fixtures/base",
                    "expect": { "forbidden_tools": ["read_file"] }
                }]
            }
        }),
    );
    assert!(suite.get("error").is_none(), "{suite}");
    let run = eval_run_and_wait(&mut host, "suite-forbidden", "emp-eval2", None);
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["results"][0]["case_id"], "case-forbidden");
    assert_eq!(run["results"][0]["passed"], false, "{run}");
    let notes = run["results"][0]["notes"].as_str().unwrap_or("");
    assert!(
        notes.contains("forbidden tool called: read_file"),
        "{notes}"
    );

    // Both failing results persisted across a fresh get.
    let fetched = host.request("company/eval/get", json!({ "run_id": run_id }));
    assert_eq!(fetched["result"]["run"]["results"][0]["passed"], false);

    assert_eq!(host.shutdown().code(), Some(0));
}
