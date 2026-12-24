mod common;

use std::path::{Path, PathBuf};

use common::{company, department, employee};
use windagent_company::Known;
use windagent_company::bundle::*;
use windagent_company_api::{ConnectorAccount, Department, EmployeeProfile, TaskKind, TeamInfo};
use windagent_disk::{ProfileRoot, TEAMS_CATALOG_DIR};
use windagent_schedule_api::{Schedule, ScheduleTrigger};
use windagent_text::sha256_hex;
use windagent_types::{DepartmentId, EmployeeId, ErrorCode, SafeU64, ScheduleId, WorkspaceId};

fn routine(employee_id: &str) -> Schedule {
    Schedule {
        id: None,
        name: format!("routine-{employee_id}"),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: SafeU64::new(3600),
        },
        workspace_id: WorkspaceId::from("ws-1"),
        prompt: "heartbeat".to_string(),
        model_ref: None,
        mode: Default::default(),
        isolation: Default::default(),
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: None,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: SafeU64::new(0),
        skipped_count: SafeU64::new(0),
        created_at_ms: SafeU64::new(0),
        updated_at_ms: SafeU64::new(0),
        warnings: Vec::new(),
        employee_id: Some(EmployeeId::from(employee_id)),
        task_kinds: vec![TaskKind::Work],
        policy: Default::default(),
        session_reuse: Default::default(),
    }
}

fn json_bytes<T: serde::Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec_pretty(value).expect("serialize fixture")
}

fn write_manifest(dir: &Path, files: &[(&str, Vec<u8>)]) {
    let mut manifest = String::new();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).expect("write bundle file");
        manifest.push_str(&format!("{}  {}\n", sha256_hex(bytes), name));
    }
    std::fs::write(dir.join(MANIFEST_FILE), manifest).expect("write manifest");
}

#[allow(clippy::too_many_arguments)]
fn write_bundle(
    catalog: &Path,
    key: &str,
    version: &str,
    includes: &[&str],
    departments: &[Department],
    employees: &[EmployeeProfile],
    routines: &[Schedule],
    accounts: Option<&[ConnectorAccount]>,
    budgets: Option<&str>,
) -> PathBuf {
    let dir = catalog.join(TEAMS_CATALOG_DIR).join(key);
    std::fs::create_dir_all(&dir).expect("create bundle dir");
    let info = TeamInfo {
        key: key.to_string(),
        version: version.to_string(),
        name: format!("Team {key}"),
        description: "fixture".to_string(),
        includes: includes.iter().map(|value| value.to_string()).collect(),
    };
    let mut files: Vec<(&str, Vec<u8>)> = vec![
        (TEAM_FILE, json_bytes(&info)),
        (DEPARTMENTS_FILE, json_bytes(&departments.to_vec())),
        (EMPLOYEES_FILE, json_bytes(&employees.to_vec())),
        (ROUTINES_FILE, json_bytes(&routines.to_vec())),
    ];
    if let Some(accounts) = accounts {
        files.push((ACCOUNTS_FILE, json_bytes(&accounts.to_vec())));
    }
    if let Some(budgets) = budgets {
        files.push((BUDGETS_FILE, budgets.as_bytes().to_vec()));
    }
    write_manifest(&dir, &files);
    dir
}

fn catalog(root: &tempfile::TempDir) -> PathBuf {
    ProfileRoot::new(root.path().join("profile")).catalog_dir()
}

#[test]
fn team_list_sorted_and_skips_malformed() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let base = employee("base-emp", "base-dept", None);
    write_bundle(
        &catalog,
        "zeta",
        "1.0.0",
        &[],
        &[department("base-dept", None)],
        &[base],
        &[],
        None,
        None,
    );
    write_bundle(
        &catalog,
        "alpha",
        "1.0.0",
        &[],
        &[department("base-dept", None)],
        &[employee("alpha-emp", "base-dept", None)],
        &[],
        None,
        None,
    );
    let malformed = catalog.join(TEAMS_CATALOG_DIR).join("broken");
    std::fs::create_dir_all(&malformed).unwrap();
    std::fs::write(malformed.join(TEAM_FILE), b"{not json").unwrap();

    let teams = list_teams(&catalog);
    let keys: Vec<&str> = teams.iter().map(|team| team.key.as_str()).collect();
    assert_eq!(keys, vec!["alpha", "zeta"]);
    assert_eq!(teams[0].name, "Team alpha");
}

#[test]
fn install_happy_path_then_uninstall_disables_and_keeps_rows() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    let account = ConnectorAccount {
        id: "acct-2".to_string(),
        label: "Worker account".to_string(),
        kind: "github".to_string(),
        credential_target: "mcp:emp-2:github:api_token".to_string(),
        owner_employee: Some(EmployeeId::from("emp-2")),
        enabled: true,
    };
    let mut emp2 = employee("emp-2", "eng", Some("emp-1"));
    emp2.connector_accounts = vec!["acct-2".to_string()];
    write_bundle(
        &catalog,
        "demo",
        "1.0.0",
        &[],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None), emp2],
        &[routine("emp-2")],
        Some(std::slice::from_ref(&account)),
        None,
    );

    let (installed, departments) = company
        .install_team(&catalog, "demo", "1.0.0", &Known::default())
        .unwrap();
    assert_eq!((installed, departments), (2, 1));
    let org_departments = company.store().list_departments().unwrap();
    assert_eq!(org_departments.len(), 1);
    assert_eq!(org_departments[0].path, "eng");
    let employees = company.store().list_employees().unwrap();
    assert_eq!(employees.len(), 2);
    assert_eq!(company.store().list_connectors().unwrap(), vec![account]);
    let schedules = company.store().catalog_schedules("demo").unwrap();
    assert_eq!(schedules, [ScheduleId::from("sched-0")]);
    assert_eq!(*fixture.routines.inserted.lock().unwrap(), schedules);
    let team = company.store().get_catalog_team("demo").unwrap().unwrap();
    assert_eq!(team.version, "1.0.0");
    assert!(team.uninstalled_ms.is_none());
    assert_eq!(company.store().catalog_members("demo").unwrap().len(), 2);

    company.uninstall_team("demo").unwrap();
    let employees = company.store().list_employees().unwrap();
    assert_eq!(employees.len(), 2, "rows are kept");
    assert!(employees.iter().all(|employee| !employee.enabled));
    let stopped = fixture.routines.stopped.lock().unwrap().clone();
    assert_eq!(stopped, ["emp-1", "emp-2", "1 schedules"]);
    assert_eq!(company.store().list_departments().unwrap().len(), 1);
    let team = company.store().get_catalog_team("demo").unwrap().unwrap();
    assert!(team.uninstalled_ms.is_some());
    assert!(company.store().catalog_members("demo").unwrap().is_empty());

    assert_eq!(
        company.uninstall_team("demo").unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        company.uninstall_team("missing").unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[test]
fn manifest_drift_refuses_with_zero_rows() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    let dir = write_bundle(
        &catalog,
        "drift",
        "1.0.0",
        &[],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None)],
        &[routine("emp-1")],
        None,
        None,
    );
    let mut bytes = std::fs::read(dir.join(EMPLOYEES_FILE)).unwrap();
    bytes.push(b'\n');
    std::fs::write(dir.join(EMPLOYEES_FILE), bytes).unwrap();

    let error = company
        .install_team(&catalog, "drift", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("sha256 mismatch"),
        "{error:?}"
    );
    assert!(company.store().list_departments().unwrap().is_empty());
    assert!(company.store().list_employees().unwrap().is_empty());
    assert!(fixture.routines.inserted.lock().unwrap().is_empty());
}

#[test]
fn bad_ref_in_second_employee_refuses_atomically() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    let mut bad = employee("emp-2", "eng", Some("emp-1"));
    bad.skills = vec!["missing-skill".to_string()];
    write_bundle(
        &catalog,
        "bad-ref",
        "1.0.0",
        &[],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None), bad],
        &[routine("emp-1")],
        None,
        None,
    );
    let error = company
        .install_team(&catalog, "bad-ref", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("missing-skill"),
        "{error:?}"
    );
    assert!(company.store().list_departments().unwrap().is_empty());
    assert!(company.store().list_employees().unwrap().is_empty());
    assert!(fixture.routines.inserted.lock().unwrap().is_empty());
    assert!(
        company
            .store()
            .get_catalog_team("bad-ref")
            .unwrap()
            .is_none()
    );
}

#[test]
fn duplicate_ids_refuse_with_zero_new_rows() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    company
        .store()
        .upsert_employee(&employee("emp-1", "eng", None))
        .unwrap();
    write_bundle(
        &catalog,
        "dup",
        "1.0.0",
        &[],
        &[department("eng2", None)],
        &[employee("emp-1", "eng2", None)],
        &[],
        None,
        None,
    );
    let error = company
        .install_team(&catalog, "dup", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("already exists"),
        "{error:?}"
    );
    assert!(company.store().list_departments().unwrap().is_empty());
    assert_eq!(company.store().list_employees().unwrap().len(), 1);
}

#[test]
fn includes_resolve_pinned_versions_and_refuse_cycles_or_missing() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    write_bundle(
        &catalog,
        "base",
        "1.0.0",
        &[],
        &[department("base-dept", None)],
        &[employee("base-emp", "base-dept", None)],
        &[],
        None,
        None,
    );
    let mut child = employee("child-emp", "child-dept", Some("base-emp"));
    child.department_id = DepartmentId::from("child-dept");
    write_bundle(
        &catalog,
        "team",
        "2.0.0",
        &["base@1.0.0"],
        &[department("child-dept", Some("base-dept"))],
        &[child],
        &[],
        None,
        None,
    );
    let (employees, departments) = company
        .install_team(&catalog, "team", "2.0.0", &Known::default())
        .unwrap();
    assert_eq!((employees, departments), (2, 2));
    let stored = company.store().list_departments().unwrap();
    let child_dept = stored
        .iter()
        .find(|dept| dept.id.as_str() == "child-dept")
        .unwrap();
    assert_eq!(child_dept.path, "base-dept/child-dept");

    // Missing pin and version mismatch refuse.
    write_bundle(
        &catalog,
        "missing-include",
        "1.0.0",
        &["ghost@1.0.0"],
        &[department("x", None)],
        &[],
        &[],
        None,
        None,
    );
    assert!(
        company
            .install_team(&catalog, "missing-include", "1.0.0", &Known::default())
            .is_err()
    );
    write_bundle(
        &catalog,
        "wrong-pin",
        "1.0.0",
        &["base@9.9.9"],
        &[department("y", None)],
        &[],
        &[],
        None,
        None,
    );
    assert!(
        company
            .install_team(&catalog, "wrong-pin", "1.0.0", &Known::default())
            .is_err()
    );

    // Cycle a -> b -> a refuses and writes nothing.
    let (before_depts, before_emps) = (
        company.store().list_departments().unwrap().len(),
        company.store().list_employees().unwrap().len(),
    );
    write_bundle(
        &catalog,
        "cycle-a",
        "1.0.0",
        &["cycle-b@1.0.0"],
        &[department("cyc-a", None)],
        &[],
        &[],
        None,
        None,
    );
    write_bundle(
        &catalog,
        "cycle-b",
        "1.0.0",
        &["cycle-a@1.0.0"],
        &[department("cyc-b", None)],
        &[],
        &[],
        None,
        None,
    );
    let error = company
        .install_team(&catalog, "cycle-a", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("cycle"),
        "{error:?}"
    );
    assert_eq!(
        company.store().list_departments().unwrap().len(),
        before_depts
    );
    assert_eq!(company.store().list_employees().unwrap().len(), before_emps);
}

#[cfg(windows)]
fn make_dir_link(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt as _;
    let output = std::process::Command::new("cmd.exe")
        .creation_flags(0x0800_0000)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("run mklink");
    assert!(output.status.success(), "mklink /J failed: {output:?}");
}

#[cfg(not(windows))]
fn make_dir_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink dir");
}

#[test]
fn manifest_rejects_junction_escape_and_does_not_echo_outside_actual_hash() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let outside_bytes = b"outside-secret-bytes";
    std::fs::write(outside.join("secret.txt"), outside_bytes).unwrap();
    let outside_hash = sha256_hex(outside_bytes);

    let bundle = root.path().join("catalog").join("teams").join("escape");
    std::fs::create_dir_all(&bundle).unwrap();
    make_dir_link(&bundle.join("link"), &outside);
    let wrong_hash = "0".repeat(64);
    std::fs::write(
        bundle.join(MANIFEST_FILE),
        format!("{wrong_hash}  link/secret.txt\n"),
    )
    .unwrap();
    let error = verify_manifest(&bundle).expect_err("junction entry must be refused");
    assert!(
        error.contains("reparse") || error.contains("symbolic link") || error.contains("escapes"),
        "{error}"
    );
    assert!(
        !error.contains(&outside_hash),
        "outside file hash must not be echoed: {error}"
    );
    assert!(error.contains("link/secret.txt"), "{error}");

    std::fs::write(
        bundle.join(MANIFEST_FILE),
        format!("{outside_hash}  link/secret.txt\n"),
    )
    .unwrap();
    let error = verify_manifest(&bundle).expect_err("junction entry must stay refused");
    assert!(
        !error.contains(&outside_hash),
        "outside file hash must not be echoed: {error}"
    );
    let _ = std::fs::remove_dir(bundle.join("link"));
}

#[test]
fn team_key_and_include_pins_reject_windows_prefix_and_escaped_bundle_dir() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    let teams_root = std::fs::canonicalize(catalog.join(TEAMS_CATALOG_DIR));
    assert!(teams_root.is_err(), "teams dir does not exist yet");
    for bad in ["C:escape", "C:foo", "../escape", ".hidden", "a/b"] {
        let error = bundle_dir(&catalog, bad).unwrap_err();
        assert!(error.contains("invalid team key"), "{bad}: {error}");
    }

    write_bundle(
        &catalog,
        "include-escape",
        "1.0.0",
        &["C:foo@1.0.0"],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None)],
        &[],
        None,
        None,
    );
    let error = company
        .install_team(&catalog, "include-escape", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("invalid team key"),
        "{error:?}"
    );
    assert!(company.store().list_departments().unwrap().is_empty());

    let outside_catalog = root.path().join("outside-catalog");
    write_bundle(
        &outside_catalog,
        "escaped",
        "1.0.0",
        &[],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None)],
        &[],
        None,
        None,
    );
    let link = catalog.join(TEAMS_CATALOG_DIR).join("escaped");
    let target = outside_catalog.join(TEAMS_CATALOG_DIR).join("escaped");
    make_dir_link(&link, &target);
    let error = company
        .install_team(&catalog, "escaped", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("escapes"),
        "{error:?}"
    );
    assert!(company.store().list_departments().unwrap().is_empty());
    let _ = std::fs::remove_dir(&link);
}

#[test]
fn budgets_and_unknown_account_owner_refuse_with_zero_rows() {
    let root = tempfile::tempdir().unwrap();
    let catalog = catalog(&root);
    let fixture = company();
    let company = &fixture.company;
    write_bundle(
        &catalog,
        "budgeted",
        "1.0.0",
        &[],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None)],
        &[],
        None,
        Some("[]"),
    );
    let error = company
        .install_team(&catalog, "budgeted", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("budgets.json"),
        "{error:?}"
    );
    assert!(company.store().list_departments().unwrap().is_empty());

    let account = ConnectorAccount {
        id: "acct-x".to_string(),
        label: "Bad owner".to_string(),
        kind: "github".to_string(),
        credential_target: "mcp:ghost:github:api_token".to_string(),
        owner_employee: Some(EmployeeId::from("ghost")),
        enabled: true,
    };
    write_bundle(
        &catalog,
        "bad-owner",
        "1.0.0",
        &[],
        &[department("eng", None)],
        &[employee("emp-1", "eng", None)],
        &[],
        Some(&[account]),
        None,
    );
    let error = company
        .install_team(&catalog, "bad-owner", "1.0.0", &Known::default())
        .unwrap_err();
    assert!(
        error.code == ErrorCode::InvalidParams && error.message.contains("owner"),
        "{error:?}"
    );
    assert!(company.store().list_employees().unwrap().is_empty());
    assert!(company.store().list_connectors().unwrap().is_empty());
}
