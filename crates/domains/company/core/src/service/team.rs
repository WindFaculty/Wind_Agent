use std::collections::BTreeSet;
use std::path::Path;

use windagent_company_api::{Department, TeamInfo};
use windagent_types::{ErrorCode, Failure, ScheduleId};

use super::{Company, Known};
use crate::error::{internal, invalid};
use crate::routines::Reach;
use crate::store::team::TeamRows;
use crate::{bundle, org};

impl Company {
    pub fn teams(&self, catalog_dir: &Path) -> Vec<TeamInfo> {
        bundle::list_teams(catalog_dir)
    }

    /// Installs a verified team with the teams it includes, all or nothing.
    /// Answers how many employees and departments came with it.
    pub fn install_team(
        &self,
        catalog_dir: &Path,
        key: &str,
        version: &str,
        known: &Known,
    ) -> Result<(u64, u64), Failure> {
        let bundle = bundle::load_bundle_tree(catalog_dir, key, version).map_err(invalid)?;
        let stored_departments = self.store.list_departments().map_err(internal)?;
        let stored_employees = self.store.list_employees().map_err(internal)?;
        let stored_connectors = self.connectors()?;

        if bundle
            .departments
            .iter()
            .any(|department| department.id.as_str().trim().is_empty())
        {
            return Err(invalid("department id must not be empty"));
        }
        for account in &bundle.connectors {
            org::validate_connector_account(account).map_err(invalid)?;
        }
        ids(
            "department",
            stored_departments.iter().map(|d| d.id.as_str()),
            bundle.departments.iter().map(|d| d.id.as_str()),
        )?;
        ids(
            "employee",
            stored_employees.iter().map(|e| e.id.as_str()),
            bundle.employees.iter().map(|e| e.id.as_str()),
        )?;
        let connector_ids = ids(
            "connector account",
            stored_connectors.iter().map(|a| a.id.as_str()),
            bundle.connectors.iter().map(|a| a.id.as_str()),
        )?;

        let departments = place_departments(&bundle.departments, stored_departments)?;
        let mut everyone = stored_employees;
        everyone.extend(bundle.employees.iter().cloned());
        for employee in &bundle.employees {
            org::validate_employee(
                employee,
                &departments,
                &everyone,
                &known.skills,
                &known.mcp_servers,
                &known.acp_agents,
            )
            .and_then(|()| org::validate_connector_refs(employee, &connector_ids))
            .map_err(invalid)?;
        }
        for account in &bundle.connectors {
            if let Some(owner) = &account.owner_employee
                && !bundle.employees.iter().any(|e| &e.id == owner)
            {
                return Err(invalid(format!(
                    "connector account {} owner {owner} is not in the bundle employees",
                    account.id
                )));
            }
        }
        for schedule in &bundle.schedules {
            let Some(employee) = &schedule.employee_id else {
                return Err(invalid(format!(
                    "catalog routine '{}' requires employee_id",
                    schedule.name
                )));
            };
            if !everyone.iter().any(|e| &e.id == employee) {
                return Err(invalid(format!(
                    "catalog routine '{}' references unknown employee {employee}",
                    schedule.name
                )));
            }
        }
        let schedules = self.routines.prepare(bundle.schedules)?;

        let rows = TeamRows {
            departments,
            employees: bundle.employees,
            connectors: bundle.connectors,
            schedules: schedules.iter().filter_map(|s| s.id.clone()).collect(),
        };
        self.store
            .install_catalog(key, version, self.clock.wall_ms(), &rows, |conn| {
                self.routines.insert(conn, &schedules)
            })
            .map_err(internal)?;
        self.routines.inserted(&rows.schedules);
        Ok((rows.employees.len() as u64, rows.departments.len() as u64))
    }

    /// Switches off everyone who came with the team and stops its schedules.
    /// All rows stay for the history.
    pub fn uninstall_team(&self, key: &str) -> Result<(), Failure> {
        if key.trim().is_empty() {
            return Err(invalid("team key must not be empty"));
        }
        let team = self.store.get_catalog_team(key).map_err(internal)?;
        if team.is_none_or(|team| team.uninstalled_ms.is_some()) {
            return Err(ErrorCode::NotFound.into());
        }
        let schedules: Vec<ScheduleId> = self.store.catalog_schedules(key).map_err(internal)?;
        for employee in self.store.catalog_members(key).map_err(internal)? {
            match self.set_employee_enabled(&employee, false) {
                Err(error) if error.code != ErrorCode::NotFound => return Err(error),
                _ => {}
            }
        }
        self.routines.stop(Reach::Schedules(&schedules))?;
        self.store
            .mark_catalog_uninstalled(key, self.clock.wall_ms())
            .map_err(internal)?;
        Ok(())
    }
}

/// All ids together; refuses one that is taken or comes twice.
fn ids<'a>(
    what: &str,
    stored: impl Iterator<Item = &'a str>,
    new: impl Iterator<Item = &'a str>,
) -> Result<Vec<String>, Failure> {
    let mut seen: BTreeSet<&str> = stored.collect();
    for id in new {
        if !seen.insert(id) {
            return Err(invalid(format!("{what} {id} already exists")));
        }
    }
    Ok(seen.into_iter().map(str::to_string).collect())
}

/// The new departments with their paths, parents before children. A parent
/// may be stored already or come with the team.
fn place_departments(
    new: &[Department],
    stored: Vec<Department>,
) -> Result<Vec<Department>, Failure> {
    let known = stored.len();
    let mut placed = stored;
    let mut waiting: Vec<&Department> = new.iter().collect();
    while !waiting.is_empty() {
        let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|department| {
            department
                .parent_id
                .as_ref()
                .is_none_or(|parent| placed.iter().any(|d| &d.id == parent))
        });
        if ready.is_empty() {
            let child = rest[0];
            return Err(invalid(format!(
                "unknown or cyclic parent department {} for {}",
                child.parent_id.as_ref().map_or("", |id| id.as_str()),
                child.id
            )));
        }
        for department in ready {
            let department = org::validated_department(department, &placed).map_err(invalid)?;
            placed.push(department);
        }
        waiting = rest;
    }
    Ok(placed.split_off(known))
}
