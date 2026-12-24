#![allow(dead_code)]

//! A company on a temporary database, with schedules that only remember what
//! they were asked.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use windagent_clock::SystemClock;
use windagent_company::demo::demo_employees;
use windagent_company::{Company, CompanyStore, Reach, Routines};
use windagent_company_api::{
    AutonomyLevel, Department, EmployeeHarness, EmployeeProfile, ModelPolicy,
};
use windagent_db::rusqlite::Connection;
use windagent_db::{Db, DbOptions, DbResult};
use windagent_schedule_api::Schedule;
use windagent_types::{DepartmentId, EmployeeId, Failure, SafeU64, ScheduleId};
use windagent_vm_api::SessionExecution;

#[derive(Default)]
pub struct Noted {
    pub stopped: Mutex<Vec<String>>,
    pub inserted: Mutex<Vec<ScheduleId>>,
}

impl Routines for Noted {
    fn stop(&self, reach: Reach<'_>) -> Result<u64, Failure> {
        let what = match reach {
            Reach::Everyone => "everyone".to_string(),
            Reach::Employee(id) => id.to_string(),
            Reach::Schedules(ids) => format!("{} schedules", ids.len()),
        };
        self.stopped.lock().unwrap().push(what);
        Ok(2)
    }

    fn prepare(&self, mut schedules: Vec<Schedule>) -> Result<Vec<Schedule>, Failure> {
        for (index, schedule) in schedules.iter_mut().enumerate() {
            schedule.id = Some(ScheduleId::new(format!("sched-{index}")));
        }
        Ok(schedules)
    }

    fn insert(&self, conn: &Connection, schedules: &[Schedule]) -> DbResult<()> {
        conn.execute("CREATE TABLE IF NOT EXISTS seen (id TEXT PRIMARY KEY)", [])?;
        for schedule in schedules {
            let id = schedule.id.as_ref().map(ScheduleId::as_str);
            conn.execute("INSERT INTO seen VALUES (?1)", [id])?;
        }
        Ok(())
    }

    fn inserted(&self, schedules: &[ScheduleId]) {
        self.inserted.lock().unwrap().extend_from_slice(schedules);
    }

    fn runs_by_state(&self) -> Result<BTreeMap<String, u64>, Failure> {
        Ok(BTreeMap::from([("done".to_string(), 3)]))
    }
}

pub struct Fixture {
    pub company: Company,
    pub routines: Arc<Noted>,
    pub dir: tempfile::TempDir,
}

pub fn store() -> (Arc<CompanyStore>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open_with(dir.path().join("work.sqlite"), DbOptions::default()).unwrap();
    (Arc::new(CompanyStore::open(Arc::new(db)).unwrap()), dir)
}

pub fn company() -> Fixture {
    let (store, dir) = store();
    let routines = Arc::new(Noted::default());
    let company = Company::open(store, routines.clone(), Arc::new(SystemClock::new())).unwrap();
    Fixture {
        company,
        routines,
        dir,
    }
}

pub fn department(id: &str, parent: Option<&str>) -> Department {
    Department {
        id: DepartmentId::from(id),
        name: format!("Dept {id}"),
        parent_id: parent.map(DepartmentId::from),
        path: String::new(),
        enabled: true,
    }
}

pub fn employee(id: &str, department: &str, reports_to: Option<&str>) -> EmployeeProfile {
    EmployeeProfile {
        id: EmployeeId::from(id),
        name: format!("Employee {id}"),
        title: "Engineer".to_string(),
        department_id: DepartmentId::from(department),
        reports_to: reports_to.map(EmployeeId::from),
        role_template: "engineer".to_string(),
        harness: EmployeeHarness::Native,
        model_policy: ModelPolicy {
            free_first: true,
            default_model: None,
            light: Vec::new(),
            standard: Vec::new(),
            strong: Vec::new(),
        },
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
        connector_accounts: Vec::new(),
        execution: SessionExecution::Host,
        vm: None,
        max_parallel_runs: SafeU64::new(1),
        autonomy: AutonomyLevel::AutoInsidePolicy,
        enabled: true,
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
    }
}

/// The demo employee with this id.
pub fn demo(id: &str) -> EmployeeProfile {
    demo_employees(0)
        .into_iter()
        .find(|employee| employee.id.as_str() == id)
        .unwrap()
}
