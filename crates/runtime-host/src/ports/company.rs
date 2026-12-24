//! What the company asks of schedules and runs, and what other parts ask of
//! the company.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use windagent_clock::Clock;
use windagent_company::{Company, Reach, Routines};
use windagent_db::rusqlite::Connection;
use windagent_db::{DbResult, to_u64};
use windagent_extension::mcp::credentials::{
    ConnectorAccountSource, ConnectorCredentialScope, scoped_connector_target,
};
use windagent_run::RunQueue;
use windagent_schedule::{ScheduleError, ScheduleRow, Timetable, insert_schedule};
use windagent_schedule_api::Schedule;
use windagent_types::{EmployeeId, ErrorCode, Failure, RunState, ScheduleId};

use crate::work::WorkStore;

pub(crate) struct EmployeeRoutines {
    pub work: Arc<WorkStore>,
    pub timetable: Arc<Timetable>,
    pub runs: Arc<RunQueue>,
    pub clock: Arc<dyn Clock>,
}

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(ErrorCode::Internal, error.to_string())
}

fn refused(error: ScheduleError) -> Failure {
    match error {
        ScheduleError::InvalidParams(message) => Failure::new(ErrorCode::InvalidParams, message),
        other => internal(format!("{other:?}")),
    }
}

impl EmployeeRoutines {
    fn in_reach(&self, reach: Reach<'_>) -> Result<Vec<ScheduleId>, Failure> {
        let schedules = self.work.schedules().list(None).map_err(internal)?;
        Ok(schedules
            .into_iter()
            .filter(|schedule| match reach {
                Reach::Everyone => schedule.employee_id.is_some(),
                Reach::Employee(id) => schedule.employee_id.as_ref() == Some(id),
                Reach::Schedules(ids) => ids.contains(&schedule.id),
            })
            .map(|schedule| schedule.id)
            .collect())
    }
}

impl Routines for EmployeeRoutines {
    fn stop(&self, reach: Reach<'_>) -> Result<u64, Failure> {
        let schedules = self.in_reach(reach)?;
        for schedule in &schedules {
            // Deleted meanwhile: nothing left to pause.
            let _ = self.timetable.set_paused(schedule, true);
        }
        let states: &[RunState] = match reach {
            Reach::Everyone => &[RunState::Queued, RunState::Running, RunState::NeedsApproval],
            _ => &[RunState::Queued],
        };
        let mut cancelled = 0;
        for state in states {
            let runs = self.runs.ledger().runs_in_state(*state).map_err(internal)?;
            for run in runs {
                // A run that ended meanwhile is not cancelled by this call.
                if schedules.contains(&run.schedule_id) && self.runs.cancel_run(&run.id).is_ok() {
                    cancelled += 1;
                }
            }
        }
        Ok(cancelled)
    }

    fn prepare(&self, schedules: Vec<Schedule>) -> Result<Vec<Schedule>, Failure> {
        let mut taken: HashSet<ScheduleId> = self
            .work
            .schedules()
            .list(None)
            .map_err(internal)?
            .into_iter()
            .map(|schedule| schedule.id)
            .collect();
        let mut prepared = Vec::with_capacity(schedules.len());
        for mut schedule in schedules {
            windagent_schedule::validate(&schedule).map_err(refused)?;
            let id = schedule
                .id
                .take()
                .unwrap_or_else(|| ScheduleId::new(format!("sched-{}", uuid::Uuid::new_v4())));
            if !taken.insert(id.clone()) {
                return Err(Failure::new(
                    ErrorCode::InvalidParams,
                    format!("schedule {id} already exists"),
                ));
            }
            schedule.id = Some(id);
            prepared.push(schedule);
        }
        Ok(prepared)
    }

    fn insert(&self, conn: &Connection, schedules: &[Schedule]) -> DbResult<()> {
        let now = self.clock.wall_ms();
        for schedule in schedules {
            let Some(id) = schedule.id.clone() else {
                continue;
            };
            let next = windagent_schedule::first_due(&schedule.trigger, now)
                .map_err(|error| windagent_db::DbError::Rejected(format!("{error:?}")))?;
            insert_schedule(conn, &ScheduleRow::new(schedule, id, next, now))?;
        }
        Ok(())
    }

    fn inserted(&self, schedules: &[ScheduleId]) {
        for schedule in schedules {
            self.timetable.changed(schedule);
        }
    }

    fn runs_by_state(&self) -> Result<BTreeMap<String, u64>, Failure> {
        let count = |conn: &Connection| -> DbResult<BTreeMap<String, u64>> {
            let mut statement = conn.prepare(
                "SELECT state, COUNT(*) FROM runs \
                 WHERE schedule_id IN (SELECT id FROM schedules WHERE employee_id IS NOT NULL) \
                 GROUP BY state",
            )?;
            let rows =
                statement.query_map([], |row| Ok((row.get(0)?, to_u64(row.get::<_, i64>(1)?))))?;
            rows.collect::<Result<_, _>>().map_err(Into::into)
        };
        self.work.with_conn(count).map_err(internal)
    }
}

/// The accounts an employee's MCP servers sign in with.
pub(crate) struct ConnectorAccounts(pub Arc<Company>);

impl ConnectorAccountSource for ConnectorAccounts {
    fn scope_for_employee(&self, employee_id: &str) -> Option<ConnectorCredentialScope> {
        let employee = self.0.employee(&EmployeeId::new(employee_id)).ok()??;
        Some(ConnectorCredentialScope {
            employee_id: employee_id.to_string(),
            connector_ids: employee.connector_accounts,
            accounts: self.0.connectors().ok()?,
        })
    }

    fn scoped_credential_targets_for_server(&self, server_id: &str) -> Vec<String> {
        let employees = self.0.store().list_employees().unwrap_or_default();
        employees
            .iter()
            .filter_map(|employee| self.scope_for_employee(employee.id.as_str()))
            .filter(|scope| scope.has_employee_scoped_credential(server_id))
            .flat_map(|scope| {
                ["oauth", "pat"]
                    .map(|kind| scoped_connector_target(scope.employee_id.trim(), server_id, kind))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_company::demo::demo_employees;
    use windagent_company::heartbeat;
    use windagent_extension::mcp::credentials::connector_account_scope_prefix;
    use windagent_types::{SafeU64, WorkspaceId};

    use crate::scheduler::Scheduler;

    fn open() -> (Arc<Scheduler>, EmployeeRoutines, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let work = Arc::new(WorkStore::open(&dir.path().join("work.sqlite")).unwrap());
        let clock: Arc<dyn Clock> = Arc::new(windagent_clock::SystemClock::new());
        let events = windagent_events::Events::default();
        let scheduler = Scheduler::open(work, Arc::clone(&clock), events).unwrap();
        let routines = EmployeeRoutines {
            work: Arc::clone(scheduler.store()),
            timetable: Arc::clone(&scheduler.schedules),
            runs: Arc::clone(&*scheduler),
            clock,
        };
        (scheduler, routines, dir)
    }

    #[test]
    fn schedules_of_a_team_are_stored_together_and_stopped_together() {
        let (scheduler, routines, _dir) = open();
        let workspace = WorkspaceId::from("ws-1");
        let new: Vec<Schedule> = demo_employees(0)
            .iter()
            .filter(|employee| employee.id.as_str() != "ceo")
            .map(|employee| heartbeat::schedule(employee, &workspace, SafeU64::new(1)))
            .collect();
        let prepared = routines.prepare(new).unwrap();
        let again = routines.prepare(vec![prepared[0].clone(), prepared[0].clone()]);
        assert_eq!(again.unwrap_err().code, ErrorCode::InvalidParams);

        routines
            .work
            .with_conn(|conn| routines.insert(conn, &prepared))
            .unwrap();
        let ids: Vec<ScheduleId> = prepared.iter().filter_map(|s| s.id.clone()).collect();
        routines.inserted(&ids);
        let queued = scheduler.schedules.run_now(&ids[0]).unwrap();
        let other = scheduler.schedules.run_now(&ids[1]).unwrap();
        assert_eq!(routines.runs_by_state().unwrap()["queued"], 2);

        assert_eq!(routines.stop(Reach::Schedules(&ids[..1])).unwrap(), 1);
        assert_eq!(
            scheduler.run_row(&queued).unwrap().state,
            RunState::Cancelled
        );
        assert_eq!(scheduler.run_row(&other).unwrap().state, RunState::Queued);
        for schedule in routines.work.schedules().list(None).unwrap() {
            assert_eq!(schedule.paused, schedule.id == ids[0]);
        }
    }

    #[test]
    fn a_server_is_reached_only_with_the_accounts_of_the_employee() {
        let (scheduler, _routines, _dir) = open();
        let accounts = ConnectorAccounts(Arc::clone(&scheduler.company));
        assert!(accounts.scope_for_employee("eng-1").is_none());
        scheduler.company.staffed().unwrap();
        let store = scheduler.company.store();
        for (id, owner) in [("acct-1", "eng-1"), ("acct-2", "qa-1")] {
            let account = windagent_company_api::ConnectorAccount {
                id: id.to_string(),
                label: id.to_string(),
                kind: "github".to_string(),
                credential_target: connector_account_scope_prefix(owner, "github"),
                owner_employee: Some(EmployeeId::from(owner)),
                enabled: true,
            };
            store.upsert_connector(&account).unwrap();
        }
        let mut engineer = store
            .get_employee(&EmployeeId::from("eng-1"))
            .unwrap()
            .unwrap();
        engineer.connector_accounts = vec!["acct-1".to_string()];
        store.upsert_employee(&engineer).unwrap();
        assert_eq!(
            accounts.scoped_credential_targets_for_server("github"),
            [
                scoped_connector_target("eng-1", "github", "oauth"),
                scoped_connector_target("eng-1", "github", "pat"),
                scoped_connector_target("qa-1", "github", "oauth"),
                scoped_connector_target("qa-1", "github", "pat"),
            ]
        );
        let theirs = accounts.scope_for_employee("eng-1").unwrap();
        assert!(theirs.account_authorizes("github", "pat"));
        let nobody = accounts.scope_for_employee("ceo").unwrap();
        assert!(!nobody.account_authorizes("github", "pat"));
        let other = accounts.scoped_credential_targets_for_server("other");
        assert!(other.is_empty());
    }
}
