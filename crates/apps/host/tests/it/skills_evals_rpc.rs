#![cfg(windows)]

//! Phase 7: skill versions with CAS restore, the eval-gated employee binding
//! promotion gate, and saved eval runs executed with the scripted mock
//! provider (no network, no VM).

use crate::common;

use std::fs;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, sha256_hex, tool};
use serde_json::{Value, json};
use windagent_company_api::EvalRun;
use windagent_disk::ProfileRoot;
use windagent_runtime_host::work::WorkStore;
use windagent_skill::render_skill_markdown;
use windagent_types::{EmployeeId, ModelRef, RunState, SafeU64};

fn open_client(profile: &ProfileFixture) -> Client {
    Client::open(profile).0
}

fn wait_job(client: &mut Client, accepted: Value) -> Value {
    let job_id = accepted["job_id"]
        .as_str()
        .unwrap_or_else(|| panic!("missing job_id: {accepted}"))
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        match job["state"].as_str() {
            Some("succeeded") => return job["result"].clone(),
            Some("failed" | "cancelled") => panic!("job {job_id} failed: {job}"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "job {job_id} timed out: {job}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn seed_employee(client: &mut Client, employee_id: &str, model: Option<(&str, &str)>) {
    client.call(
        "company.org.upsert",
        json!({
            "department_id": "eng",
            "spec": {
                "name": "Engineering",
                "enabled": true
            }
        }),
    );
    let mut policy = json!({
        "free_first": false,
        "light": [],
        "standard": [],
        "strong": []
    });
    if let Some((provider, model)) = model {
        policy["default_model"] = json!({ "provider_id": provider, "model_id": model });
    }
    client.call(
        "company.employee.upsert",
        json!({
            "employee_id": employee_id,
            "spec": {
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
                "enabled": true
            }
        }),
    );
}

fn upsert_skill(client: &mut Client, name: &str, description: &str, body: &str) {
    client.call(
        "skill.upsert",
        json!({ "name": name, "description": description, "body": body }),
    );
}

fn skill_versions(client: &mut Client, name: &str) -> Vec<Value> {
    let response = client.call("skill.version.list", json!({ "name": name }));
    response["items"]
        .as_array()
        .expect("versions array")
        .clone()
}

fn eval_run_and_wait(
    client: &mut Client,
    suite_id: &str,
    employee_id: &str,
    skill_version: Option<&str>,
) -> Value {
    let mut params = json!({ "suite_id": suite_id, "employee_id": employee_id });
    if let Some(version) = skill_version {
        params["skill_version"] = json!(version);
    }
    let accepted = client.call("company.eval.run", params);
    let started = wait_job(client, accepted);
    let eval_run_id = started["eval_run_id"]
        .as_str()
        .expect("eval run id")
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let run = client.call("company.eval.get", json!({ "eval_run_id": eval_run_id }));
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
        let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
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

    let mut client = open_client(&profile);
    let got = client.call(
        "company.eval.get",
        json!({ "eval_run_id": "eval-left-running" }),
    );
    assert_eq!(got["state"], "failed", "{got}");
    assert_eq!(got["notes"], "host stopped", "{got}");
    assert!(
        !leftover.exists(),
        "leftover eval case directory must be removed on host start"
    );
    client.close();
}

#[test]
fn skill_upsert_records_versions_and_restore_uses_cas_forward() {
    let profile = ProfileFixture::new();
    let mut client = open_client(&profile);

    let mut expected = Vec::new();
    for (index, body) in ["body one", "body two", "body three"].iter().enumerate() {
        let description = format!("Version {}", index + 1);
        upsert_skill(&mut client, "ver-skill", &description, body);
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

    let versions = skill_versions(&mut client, "ver-skill");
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
    let stale = client.error(
        "skill.version.restore",
        json!({
            "name": "ver-skill",
            "version": v1,
            "expected_version": v2
        }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    let skill_md = profile
        .root()
        .join("skills")
        .join("authored")
        .join("ver-skill")
        .join("SKILL.md");
    assert_eq!(fs::read_to_string(&skill_md).expect("read SKILL.md"), c3);

    let missing = client.error(
        "skill.version.restore",
        json!({
            "name": "ver-skill",
            "version": "0".repeat(64),
            "expected_version": v3
        }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    // Restore-forward writes the old content back and moves the head pointer.
    let restored = client.call(
        "skill.version.restore",
        json!({
            "name": "ver-skill",
            "version": v1,
            "expected_version": v3
        }),
    );
    assert_eq!(restored["name"], "ver-skill");
    assert_eq!(restored["version"], v1);
    assert_eq!(fs::read_to_string(&skill_md).expect("read SKILL.md"), c1);

    // Head is now v1: the old head v3 is stale, v1 succeeds and restores v3.
    let stale_again = client.error(
        "skill.version.restore",
        json!({
            "name": "ver-skill",
            "version": v3,
            "expected_version": v3
        }),
    );
    assert_eq!(stale_again["code"], "conflict", "{stale_again}");
    let forward = client.call(
        "skill.version.restore",
        json!({
            "name": "ver-skill",
            "version": v3,
            "expected_version": v1
        }),
    );
    assert_eq!(forward["version"], v3);
    assert_eq!(fs::read_to_string(&skill_md).expect("read SKILL.md"), c3);

    // Same-content restore reuses the immutable hash row; history stays 3 rows.
    let versions = skill_versions(&mut client, "ver-skill");
    assert_eq!(versions.len(), 3, "{versions:?}");
    assert_eq!(versions[0]["version"], v3);

    client.close();
}

#[test]
fn binding_gate_refuses_without_passing_eval_and_stores_override_reason() {
    let profile = ProfileFixture::new();
    let mut client = open_client(&profile);
    seed_employee(&mut client, "emp-gate", None);
    upsert_skill(&mut client, "gate-skill", "Gate skill", "gate body");
    let versions = skill_versions(&mut client, "gate-skill");
    let version = versions[0]["version"]
        .as_str()
        .expect("version")
        .to_string();

    // No passing eval and no override reason: refuse naming the missing eval.
    let refused = client.error(
        "skill.binding.set",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": version,
            "override_reason": ""
        }),
    );
    assert_eq!(refused["code"], "invalid_params", "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|message| message.contains("eval")),
        "{refused}"
    );
    let blank_reason = client.error(
        "skill.binding.set",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": version,
            "override_reason": "   "
        }),
    );
    assert_eq!(blank_reason["code"], "invalid_params", "{blank_reason}");

    // Owner override is stored verbatim.
    let binding = client.call(
        "skill.binding.set",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": version,
            "override_reason": "owner approved before eval exists"
        }),
    );
    assert_eq!(binding["employee_id"], "emp-gate");
    assert_eq!(binding["skill"], "gate-skill");
    assert_eq!(binding["version"], version);
    assert_eq!(
        binding["override_reason"],
        "owner approved before eval exists"
    );

    // Unknown employee or version are refused.
    let unknown_employee = client.error(
        "skill.binding.set",
        json!({
            "employee_id": "emp-missing",
            "skill": "gate-skill",
            "version": version,
            "override_reason": "irrelevant"
        }),
    );
    assert_eq!(unknown_employee["code"], "not_found", "{unknown_employee}");
    let unknown_version = client.error(
        "skill.binding.set",
        json!({
            "employee_id": "emp-gate",
            "skill": "gate-skill",
            "version": "f".repeat(64),
            "override_reason": "irrelevant"
        }),
    );
    assert_eq!(unknown_version["code"], "not_found", "{unknown_version}");

    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("fixtures/base/README.md", "base fixture\n")]);
    let mut client = open_client(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    seed_employee(&mut client, "emp-eval", Some(("mock", "mock")));
    upsert_skill(&mut client, "eval-skill", "Eval skill", "follow the steps");
    let versions = skill_versions(&mut client, "eval-skill");
    let version = versions[0]["version"]
        .as_str()
        .expect("version")
        .to_string();

    let suite = client.call(
        "company.eval.suite.upsert",
        json!({
            "suite_id": "suite-pass",
            "spec": {
                "name": "Pass suite",
                "workspace_id": workspace_id,
                "cases": [{
                    "case_id": "case-1",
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
    assert_eq!(suite["suite_id"], "suite-pass");

    let run = eval_run_and_wait(&mut client, "suite-pass", "emp-eval", Some(&version));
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
    let run_id = run["eval_run_id"].as_str().expect("eval run id");
    let fetched = client.call("company.eval.get", json!({ "eval_run_id": run_id }));
    assert_eq!(fetched["state"], "done");
    assert_eq!(fetched["results"][0]["passed"], true);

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
    let bound = client.call(
        "skill.binding.set",
        json!({
            "employee_id": "emp-eval",
            "skill": "eval-skill",
            "version": version,
            "override_reason": "should be cleared by the gate"
        }),
    );
    assert!(bound.get("override_reason").is_none(), "{bound}");
    assert_eq!(bound["version"], version);

    client.close();
}

#[test]
fn eval_runner_failing_test_and_forbidden_tool_score_false() {
    let mock = MockProvider::start(vec![MockStep::Text("done".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("fixtures/base/README.md", "base fixture\n")]);
    let mut client = open_client(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    seed_employee(&mut client, "emp-eval2", Some(("mock", "mock")));

    client.call(
        "company.eval.suite.upsert",
        json!({
            "suite_id": "suite-fail",
            "spec": {
                "name": "Fail suite",
                "workspace_id": workspace_id,
                "cases": [{
                    "case_id": "case-fail",
                    "prompt": "Do nothing.",
                    "fixture": "fixtures/base",
                    "expect": {
                        "must_pass_tests": ["exit 1"],
                        "must_touch": [],
                        "forbidden_tools": []
                    }
                }]
            }
        }),
    );
    let run = eval_run_and_wait(&mut client, "suite-fail", "emp-eval2", None);
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["results"][0]["case_id"], "case-fail");
    assert_eq!(run["results"][0]["passed"], false, "{run}");
    let notes = run["results"][0]["notes"].as_str().unwrap_or("");
    assert!(notes.contains("exit 1"), "{notes}");
    let run_id = run["eval_run_id"]
        .as_str()
        .expect("eval run id")
        .to_string();

    // Swap the mock to call a forbidden tool on the next fresh session.
    mock.set_steps(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("done".to_string()),
    ]);
    client.call(
        "company.eval.suite.upsert",
        json!({
            "suite_id": "suite-forbidden",
            "spec": {
                "name": "Forbidden suite",
                "workspace_id": workspace_id,
                "cases": [{
                    "case_id": "case-forbidden",
                    "prompt": "Read README.md.",
                    "fixture": "fixtures/base",
                    "expect": {
                        "must_pass_tests": [],
                        "must_touch": [],
                        "forbidden_tools": ["read_file"]
                    }
                }]
            }
        }),
    );
    let run = eval_run_and_wait(&mut client, "suite-forbidden", "emp-eval2", None);
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["results"][0]["case_id"], "case-forbidden");
    assert_eq!(run["results"][0]["passed"], false, "{run}");
    let notes = run["results"][0]["notes"].as_str().unwrap_or("");
    assert!(
        notes.contains("forbidden tool called: read_file"),
        "{notes}"
    );

    // Both failing results persisted across a fresh get.
    let fetched = client.call("company.eval.get", json!({ "eval_run_id": run_id }));
    assert_eq!(fetched["results"][0]["passed"], false);

    client.close();
}
