//! Local team catalog (Phase 8): validates and installs verified team
//! bundles from `<catalog>/teams/<key>/`, lists them, and uninstalls them
//! while keeping every employee/department/schedule row for history.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

use serde::de::DeserializeOwned;
use windagent_company_api::{ConnectorAccount, Department, EmployeeProfile, TeamInfo};
use windagent_schedule_api::Schedule;
use windagent_types::{DepartmentId, RunState, ScheduleId};

use super::company::{
    validate_connector_account, validate_connector_refs, validate_employee, validated_department,
};
use super::{Scheduler, SchedulerError};
use crate::work::catalog::CatalogInstallRows;
use crate::work::schedules::ScheduleRow;
use windagent_text::sha256_hex;

const TEAM_FILE: &str = "TEAM.json";
const DEPARTMENTS_FILE: &str = "departments.json";
const EMPLOYEES_FILE: &str = "employees.json";
const ROUTINES_FILE: &str = "routines.json";
const ACCOUNTS_FILE: &str = "accounts.json";
const BUDGETS_FILE: &str = "budgets.json";
const MANIFEST_FILE: &str = "manifest.sha256";
const REQUIRED_FILES: [&str; 4] = [TEAM_FILE, DEPARTMENTS_FILE, EMPLOYEES_FILE, ROUTINES_FILE];

struct BundleData {
    info: TeamInfo,
    departments: Vec<Department>,
    employees: Vec<EmployeeProfile>,
    connectors: Vec<ConnectorAccount>,
    schedules: Vec<Schedule>,
}

impl BundleData {
    fn empty(key: &str, version: &str) -> Self {
        Self {
            info: TeamInfo {
                key: key.to_string(),
                version: version.to_string(),
                name: String::new(),
                description: String::new(),
                includes: Vec::new(),
            },
            departments: Vec::new(),
            employees: Vec::new(),
            connectors: Vec::new(),
            schedules: Vec::new(),
        }
    }
}

/// Scans `<catalog_dir>/teams/*/TEAM.json`, skipping malformed entries and
/// returning valid teams sorted by key.
#[must_use]
pub fn list_teams(catalog_dir: &Path) -> Vec<TeamInfo> {
    let mut teams = Vec::new();
    let teams_root = catalog_dir.join(windagent_store::paths::TEAMS_CATALOG_DIR);
    let Ok(entries) = fs::read_dir(&teams_root) else {
        return teams;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(key) = name.to_str() else {
            continue;
        };
        let Ok(dir) = bundle_dir(catalog_dir, key) else {
            continue;
        };
        let path = dir.join(TEAM_FILE);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || is_reparse(&metadata) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(info) = serde_json::from_slice::<TeamInfo>(&bytes) else {
            continue;
        };
        teams.push(info);
    }
    teams.sort_by(|left, right| left.key.cmp(&right.key));
    teams
}

fn validate_team_key(key: &str) -> Result<(), String> {
    let mut components = Path::new(key).components();
    let Some(Component::Normal(name)) = components.next() else {
        return Err(format!("invalid team key '{key}'"));
    };
    if components.next().is_some()
        || name.to_str() != Some(key)
        || key.is_empty()
        || key.starts_with('.')
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(format!("invalid team key '{key}'"));
    }
    Ok(())
}

fn bundle_dir(catalog_dir: &Path, key: &str) -> Result<PathBuf, String> {
    validate_team_key(key)?;
    let teams_root = catalog_dir.join(windagent_store::paths::TEAMS_CATALOG_DIR);
    let canonical_root =
        fs::canonicalize(&teams_root).map_err(|_| format!("team bundle '{key}' not found"))?;
    let resolved = fs::canonicalize(canonical_root.join(key))
        .map_err(|_| format!("team bundle '{key}' not found"))?;
    if !resolved.starts_with(&canonical_root) {
        return Err(format!(
            "team bundle '{key}' escapes the catalog teams directory"
        ));
    }
    Ok(resolved)
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn resolve_bundle_entry(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = safe_relative_path(root, relative)?;
    let mut current = root.to_path_buf();
    let Ok(relative_path) = path.strip_prefix(root) else {
        return Err(format!("manifest path '{relative}' escapes the bundle"));
    };
    for component in relative_path.components() {
        let Component::Normal(part) = component else {
            return Err(format!(
                "manifest path '{relative}' must not contain parent or root components"
            ));
        };
        current.push(part);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("manifest entry '{relative}' is missing"));
            }
            Err(error) => {
                return Err(format!(
                    "manifest entry '{relative}' is unreadable: {error}"
                ));
            }
        };
        if metadata.file_type().is_symlink() || is_reparse(&metadata) {
            return Err(format!(
                "manifest entry '{relative}' is a symbolic link or reparse point"
            ));
        }
    }
    let canonical = fs::canonicalize(&current)
        .map_err(|error| format!("manifest entry '{relative}' is unreadable: {error}"))?;
    if !canonical.starts_with(root) {
        return Err(format!("manifest entry '{relative}' escapes the bundle"));
    }
    Ok(canonical)
}

fn safe_relative_path(base: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if relative.trim().is_empty() || path.is_absolute() {
        return Err(format!("manifest path '{relative}' must be relative"));
    }
    let mut out = base.to_path_buf();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => {
                return Err(format!(
                    "manifest path '{relative}' must not contain parent or root components"
                ));
            }
        }
    }
    Ok(out)
}

fn verify_manifest(bundle_dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let root = fs::canonicalize(bundle_dir)
        .map_err(|error| format!("cannot resolve bundle directory: {error}"))?;
    let manifest_path = match resolve_bundle_entry(&root, MANIFEST_FILE) {
        Ok(path) => path,
        Err(reason) => return Err(format!("cannot read manifest.sha256: {reason}")),
    };
    let manifest_meta = fs::symlink_metadata(&manifest_path)
        .map_err(|error| format!("cannot read manifest.sha256: {error}"))?;
    if !manifest_meta.is_file() {
        return Err("cannot read manifest.sha256: not a file".to_string());
    }
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("cannot read manifest.sha256: {error}"))?;
    let mut files = BTreeMap::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let Some((hash, relative)) = line.split_once("  ") else {
            return Err(format!(
                "malformed manifest.sha256 line {}: {line}",
                index + 1
            ));
        };
        let hash = hash.trim();
        let relative = relative.trim();
        if relative.is_empty() || relative == MANIFEST_FILE {
            return Err(format!("invalid manifest path '{relative}'"));
        }
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("invalid sha256 for '{relative}' in manifest"));
        }
        let path = resolve_bundle_entry(&root, relative)?;
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("manifest entry '{relative}' is missing: {error}"))?;
        if !metadata.is_file() {
            return Err(format!("manifest entry '{relative}' is missing"));
        }
        let bytes = fs::read(&path)
            .map_err(|error| format!("manifest entry '{relative}' is unreadable: {error}"))?;
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(hash) {
            return Err(format!(
                "sha256 mismatch for '{relative}': manifest {hash}, actual {actual}"
            ));
        }
        files.insert(relative.to_string(), bytes);
    }
    Ok(files)
}

fn parse_file<T: DeserializeOwned>(
    files: &BTreeMap<String, Vec<u8>>,
    name: &str,
    team_key: &str,
) -> Result<T, String> {
    let bytes = files
        .get(name)
        .ok_or_else(|| format!("manifest for '{team_key}' does not list required file {name}"))?;
    serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid {name} for '{team_key}': {error}"))
}

fn parse_bundle(catalog_dir: &Path, key: &str, version: &str) -> Result<BundleData, String> {
    let dir = bundle_dir(catalog_dir, key)?;
    if !dir.is_dir() {
        return Err(format!("team bundle '{key}' not found"));
    }
    let files = verify_manifest(&dir)?;
    let info: TeamInfo = parse_file(&files, TEAM_FILE, key)?;
    if info.key != key || info.version != version {
        return Err(format!(
            "team bundle for '{key}@{version}' declares '{}@{}'",
            info.key, info.version
        ));
    }
    for required in REQUIRED_FILES {
        if !files.contains_key(required) {
            return Err(format!(
                "manifest for '{key}' does not list required file {required}"
            ));
        }
    }
    if !files.contains_key(BUDGETS_FILE) && dir.join(BUDGETS_FILE).exists() {
        return Err(format!(
            "team '{key}' contains budgets.json not listed in manifest.sha256"
        ));
    }
    if files.contains_key(BUDGETS_FILE) {
        return Err(format!(
            "team '{key}' budgets.json is not supported; configure budgets in settings"
        ));
    }
    if !files.contains_key(ACCOUNTS_FILE) && dir.join(ACCOUNTS_FILE).exists() {
        return Err(format!(
            "team '{key}' contains accounts.json not listed in manifest.sha256"
        ));
    }
    let departments = parse_file(&files, DEPARTMENTS_FILE, key)?;
    let employees = parse_file(&files, EMPLOYEES_FILE, key)?;
    let schedules = parse_file(&files, ROUTINES_FILE, key)?;
    let connectors = match files.get(ACCOUNTS_FILE) {
        Some(bytes) => serde_json::from_slice(bytes)
            .map_err(|error| format!("invalid {ACCOUNTS_FILE} for '{key}': {error}"))?,
        None => Vec::new(),
    };
    Ok(BundleData {
        info,
        departments,
        employees,
        connectors,
        schedules,
    })
}

fn parse_include_pin(include: &str) -> Result<(String, String), String> {
    let Some((key, version)) = include.rsplit_once('@') else {
        return Err(format!(
            "invalid include pin '{include}'; expected key@version"
        ));
    };
    if key.trim().is_empty() || version.trim().is_empty() {
        return Err(format!(
            "invalid include pin '{include}'; expected key@version"
        ));
    }
    Ok((key.to_string(), version.to_string()))
}

fn collect_bundle(
    catalog_dir: &Path,
    key: &str,
    version: &str,
    stack: &mut Vec<String>,
    visited: &mut BTreeMap<String, String>,
    merged: &mut BundleData,
) -> Result<(), String> {
    if stack.iter().any(|current| current == key) {
        return Err(format!("catalog include cycle at '{key}'"));
    }
    if let Some(existing) = visited.get(key) {
        if existing == version {
            return Ok(());
        }
        return Err(format!(
            "catalog includes pin conflicting versions for '{key}': {existing} and {version}"
        ));
    }
    stack.push(key.to_string());
    let bundle = parse_bundle(catalog_dir, key, version)?;
    if stack.len() == 1 {
        merged.info = bundle.info.clone();
    }
    merged.departments.extend(bundle.departments);
    merged.employees.extend(bundle.employees);
    merged.connectors.extend(bundle.connectors);
    merged.schedules.extend(bundle.schedules);
    for include in &bundle.info.includes {
        let (include_key, include_version) = parse_include_pin(include)?;
        collect_bundle(
            catalog_dir,
            &include_key,
            &include_version,
            stack,
            visited,
            merged,
        )?;
    }
    stack.pop();
    visited.insert(key.to_string(), version.to_string());
    Ok(())
}

fn load_bundle_tree(catalog_dir: &Path, key: &str, version: &str) -> Result<BundleData, String> {
    let mut merged = BundleData::empty(key, version);
    let mut stack = Vec::new();
    let mut visited = BTreeMap::new();
    collect_bundle(
        catalog_dir,
        key,
        version,
        &mut stack,
        &mut visited,
        &mut merged,
    )?;
    Ok(merged)
}

impl Scheduler {
    pub fn company_team_list(&self, catalog_dir: &Path) -> Vec<TeamInfo> {
        list_teams(catalog_dir)
    }

    /// Installs one verified team bundle (and its pinned includes)
    /// atomically. Every reference is validated before the single store
    /// transaction; any refusal leaves zero rows written.
    pub fn company_team_install(
        &self,
        catalog_dir: &Path,
        key: &str,
        version: &str,
        known_skills: &[String],
        known_mcp_servers: &[String],
        known_acp_agents: &[String],
    ) -> Result<(u64, u64), SchedulerError> {
        let bundle =
            load_bundle_tree(catalog_dir, key, version).map_err(SchedulerError::InvalidParams)?;

        let stored_departments = self.store.list_departments()?;
        let stored_employees = self.store.list_employees()?;
        let stored_connectors = self.store.list_connectors()?;
        let stored_schedules = self.store.list_schedules(None)?;

        let mut seen_departments: BTreeSet<String> = stored_departments
            .iter()
            .map(|department| department.id.as_str().to_string())
            .collect();
        for department in &bundle.departments {
            if department.id.as_str().trim().is_empty() {
                return Err(SchedulerError::InvalidParams(
                    "department id must not be empty".to_string(),
                ));
            }
            if !seen_departments.insert(department.id.as_str().to_string()) {
                return Err(SchedulerError::InvalidParams(format!(
                    "department {} already exists",
                    department.id
                )));
            }
        }

        let mut seen_employees: BTreeSet<String> = stored_employees
            .iter()
            .map(|employee| employee.id.as_str().to_string())
            .collect();
        let bundle_employee_ids: BTreeSet<String> = bundle
            .employees
            .iter()
            .map(|employee| employee.id.as_str().to_string())
            .collect();
        for employee in &bundle.employees {
            if !seen_employees.insert(employee.id.as_str().to_string()) {
                return Err(SchedulerError::InvalidParams(format!(
                    "employee {} already exists",
                    employee.id
                )));
            }
        }

        let mut seen_connectors: BTreeSet<String> = stored_connectors
            .iter()
            .map(|account| account.id.clone())
            .collect();
        for account in &bundle.connectors {
            validate_connector_account(account).map_err(SchedulerError::InvalidParams)?;
            if !seen_connectors.insert(account.id.clone()) {
                return Err(SchedulerError::InvalidParams(format!(
                    "connector account {} already exists",
                    account.id
                )));
            }
        }
        let connector_ids: Vec<String> = seen_connectors.iter().cloned().collect();

        // Resolve bundle departments in parent-before-child order against
        // the stored departments (a parent may live in the store or the
        // same bundle/includes); recalculate paths with the host helper.
        let mut resolved_departments = stored_departments.clone();
        let mut remaining = bundle.departments.clone();
        while !remaining.is_empty() {
            let mut progress = false;
            let mut pending = Vec::new();
            for department in remaining {
                let parent_ready = department.parent_id.as_ref().is_none_or(|parent| {
                    resolved_departments
                        .iter()
                        .any(|existing| &existing.id == parent)
                });
                if parent_ready {
                    let validated = validated_department(&department, &resolved_departments)
                        .map_err(SchedulerError::InvalidParams)?;
                    resolved_departments.push(validated);
                    progress = true;
                } else {
                    pending.push(department);
                }
            }
            if !progress {
                let parent = pending
                    .first()
                    .and_then(|department| department.parent_id.as_ref())
                    .map(DepartmentId::as_str)
                    .unwrap_or("");
                let child = pending
                    .first()
                    .map(|department| department.id.as_str())
                    .unwrap_or("");
                return Err(SchedulerError::InvalidParams(format!(
                    "unknown or cyclic parent department {parent} for {child}"
                )));
            }
            remaining = pending;
        }
        let validated_bundle_departments: Vec<Department> =
            resolved_departments[stored_departments.len()..].to_vec();

        let mut merged_employees = stored_employees.clone();
        merged_employees.extend(bundle.employees.iter().cloned());
        let merged_employee_ids: BTreeSet<&str> = merged_employees
            .iter()
            .map(|employee| employee.id.as_str())
            .collect();

        for employee in &bundle.employees {
            validate_employee(
                employee,
                &validated_bundle_departments,
                &merged_employees,
                known_skills,
                known_mcp_servers,
                known_acp_agents,
            )
            .map_err(SchedulerError::InvalidParams)?;
            validate_connector_refs(employee, &connector_ids)
                .map_err(SchedulerError::InvalidParams)?;
        }

        for account in &bundle.connectors {
            if let Some(owner) = &account.owner_employee
                && !bundle_employee_ids.contains(owner.as_str())
            {
                return Err(SchedulerError::InvalidParams(format!(
                    "connector account {} owner {} is not in the bundle employees",
                    account.id, owner
                )));
            }
        }

        let now = self.clock.wall_ms();
        let mut seen_schedule_ids: BTreeSet<String> = stored_schedules
            .iter()
            .map(|schedule| schedule.id.as_str().to_string())
            .collect();
        let mut schedule_rows: Vec<ScheduleRow> = Vec::with_capacity(bundle.schedules.len());
        for schedule in &bundle.schedules {
            super::validate_schedule_input(schedule).map_err(|error| match error {
                SchedulerError::InvalidParams(message) => SchedulerError::InvalidParams(message),
                other => other,
            })?;
            let Some(employee_id) = &schedule.employee_id else {
                return Err(SchedulerError::InvalidParams(format!(
                    "catalog routine '{}' requires employee_id",
                    schedule.name
                )));
            };
            if !merged_employee_ids.contains(employee_id.as_str()) {
                return Err(SchedulerError::InvalidParams(format!(
                    "catalog routine '{}' references unknown employee {employee_id}",
                    schedule.name
                )));
            }
            let id = schedule
                .id
                .clone()
                .unwrap_or_else(|| ScheduleId::new(format!("sched-{}", uuid::Uuid::new_v4())));
            if !seen_schedule_ids.insert(id.as_str().to_string()) {
                return Err(SchedulerError::InvalidParams(format!(
                    "schedule {id} already exists"
                )));
            }
            let next = super::initial_next(&schedule.trigger, now)?;
            let row = super::row_from_input(schedule, id, next, now);
            schedule_rows.push(row);
        }

        let installed_employees = bundle.employees.len() as u64;
        let installed_departments = validated_bundle_departments.len() as u64;
        let rows = CatalogInstallRows {
            departments: validated_bundle_departments,
            employees: bundle.employees,
            connectors: bundle.connectors,
            schedules: schedule_rows,
        };
        self.store.install_catalog(key, version, now, &rows)?;
        for schedule in &rows.schedules {
            self.emit_schedule_changed(&schedule.id);
        }
        Ok((installed_employees, installed_departments))
    }

    /// Disables every employee installed from `key` (reusing the existing
    /// set_enabled path: schedules pause and queued runs cancel), keeps all
    /// rows/history, and records `uninstalled_ms` on the team row.
    pub fn company_team_uninstall(&self, key: &str) -> Result<(), SchedulerError> {
        if key.trim().is_empty() {
            return Err(SchedulerError::InvalidParams(
                "team key must not be empty".to_string(),
            ));
        }
        let team = self.store.get_catalog_team(key)?;
        let Some(team) = team.filter(|team| team.uninstalled_ms.is_none()) else {
            return Err(SchedulerError::NotFound);
        };
        let _ = team;
        let installed_schedules = self.store.catalog_schedules(key)?;
        for employee_id in self.store.catalog_members(key)? {
            match self.company_set_employee_enabled(&employee_id, false) {
                Ok(_) | Err(SchedulerError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        let schedule_ids: BTreeSet<String> = installed_schedules
            .iter()
            .map(|schedule_id| schedule_id.as_str().to_string())
            .collect();
        for schedule_id in &installed_schedules {
            match self.set_paused(schedule_id, true) {
                Ok(()) | Err(SchedulerError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        if !schedule_ids.is_empty() {
            for run in self
                .store
                .list_runs(None, None, Some(RunState::Queued), 10_000)?
            {
                if schedule_ids.contains(run.schedule_id.as_str()) {
                    let _ = self.cancel_run(&run.id);
                }
            }
        }
        if !self
            .store
            .mark_catalog_uninstalled(key, self.clock.wall_ms())?
        {
            return Err(SchedulerError::NotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use windagent_company_api::{
        AutonomyLevel, ConnectorAccount, Department, EmployeeHarness, EmployeeProfile, ModelPolicy,
        TaskKind,
    };
    use windagent_schedule_api::{Schedule, ScheduleTrigger};
    use windagent_store::ProfileRoot;
    use windagent_types::{EmployeeId, SafeU64, WorkspaceId};
    use windagent_vm_api::SessionExecution;

    use crate::base::clock::SystemClock;

    fn department(id: &str, parent: Option<&str>) -> Department {
        Department {
            id: DepartmentId::from(id),
            name: format!("Dept {id}"),
            parent_id: parent.map(DepartmentId::from),
            path: String::new(),
            enabled: true,
        }
    }

    fn employee(id: &str, department: &str, reports_to: Option<&str>) -> EmployeeProfile {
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
        let dir = catalog
            .join(windagent_store::paths::TEAMS_CATALOG_DIR)
            .join(key);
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

    fn scheduler() -> (Arc<Scheduler>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let scheduler = Scheduler::open(
            Arc::new(crate::work::WorkStore::open(&dir.path().join("schedules.sqlite")).unwrap()),
            Arc::new(SystemClock::new()),
            windagent_events::Events::default(),
        )
        .unwrap();
        (scheduler, dir)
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
        let malformed = catalog
            .join(windagent_store::paths::TEAMS_CATALOG_DIR)
            .join("broken");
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
        let (scheduler, _db_dir) = scheduler();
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

        let (installed, departments) = scheduler
            .company_team_install(&catalog, "demo", "1.0.0", &[], &[], &[])
            .unwrap();
        assert_eq!((installed, departments), (2, 1));
        let org_departments = scheduler.store().list_departments().unwrap();
        assert_eq!(org_departments.len(), 1);
        assert_eq!(org_departments[0].path, "eng");
        let employees = scheduler.store().list_employees().unwrap();
        assert_eq!(employees.len(), 2);
        assert_eq!(scheduler.store().list_connectors().unwrap(), vec![account]);
        let schedules = scheduler.store().list_schedules(None).unwrap();
        assert_eq!(schedules.len(), 1);
        assert_eq!(
            schedules[0].employee_id.as_ref().map(EmployeeId::as_str),
            Some("emp-2")
        );
        assert!(!schedules[0].paused);
        assert!(schedules[0].enabled);
        let team = scheduler.store().get_catalog_team("demo").unwrap().unwrap();
        assert_eq!(team.version, "1.0.0");
        assert!(team.uninstalled_ms.is_none());
        assert_eq!(scheduler.store().catalog_members("demo").unwrap().len(), 2);

        scheduler.company_team_uninstall("demo").unwrap();
        let employees = scheduler.store().list_employees().unwrap();
        assert_eq!(employees.len(), 2, "rows are kept");
        assert!(employees.iter().all(|employee| !employee.enabled));
        let schedules = scheduler.store().list_schedules(None).unwrap();
        assert_eq!(schedules.len(), 1);
        assert!(schedules[0].paused);
        assert_eq!(scheduler.store().list_departments().unwrap().len(), 1);
        let team = scheduler.store().get_catalog_team("demo").unwrap().unwrap();
        assert!(team.uninstalled_ms.is_some());
        assert!(
            scheduler
                .store()
                .catalog_members("demo")
                .unwrap()
                .is_empty()
        );

        assert!(matches!(
            scheduler.company_team_uninstall("demo"),
            Err(SchedulerError::NotFound)
        ));
        assert!(matches!(
            scheduler.company_team_uninstall("missing"),
            Err(SchedulerError::NotFound)
        ));
    }

    #[test]
    fn manifest_drift_refuses_with_zero_rows() {
        let root = tempfile::tempdir().unwrap();
        let catalog = catalog(&root);
        let (scheduler, _db_dir) = scheduler();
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

        let error = scheduler
            .company_team_install(&catalog, "drift", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("sha256 mismatch")),
            "{error:?}"
        );
        assert!(scheduler.store().list_departments().unwrap().is_empty());
        assert!(scheduler.store().list_employees().unwrap().is_empty());
        assert!(scheduler.store().list_schedules(None).unwrap().is_empty());
    }

    #[test]
    fn bad_ref_in_second_employee_refuses_atomically() {
        let root = tempfile::tempdir().unwrap();
        let catalog = catalog(&root);
        let (scheduler, _db_dir) = scheduler();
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
        let error = scheduler
            .company_team_install(&catalog, "bad-ref", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("missing-skill")),
            "{error:?}"
        );
        assert!(scheduler.store().list_departments().unwrap().is_empty());
        assert!(scheduler.store().list_employees().unwrap().is_empty());
        assert!(scheduler.store().list_schedules(None).unwrap().is_empty());
        assert!(
            scheduler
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
        let (scheduler, _db_dir) = scheduler();
        scheduler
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
        let error = scheduler
            .company_team_install(&catalog, "dup", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("already exists")),
            "{error:?}"
        );
        assert!(scheduler.store().list_departments().unwrap().is_empty());
        assert_eq!(scheduler.store().list_employees().unwrap().len(), 1);
    }

    #[test]
    fn includes_resolve_pinned_versions_and_refuse_cycles_or_missing() {
        let root = tempfile::tempdir().unwrap();
        let catalog = catalog(&root);
        let (scheduler, _db_dir) = scheduler();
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
        let (employees, departments) = scheduler
            .company_team_install(&catalog, "team", "2.0.0", &[], &[], &[])
            .unwrap();
        assert_eq!((employees, departments), (2, 2));
        let stored = scheduler.store().list_departments().unwrap();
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
            scheduler
                .company_team_install(&catalog, "missing-include", "1.0.0", &[], &[], &[])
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
            scheduler
                .company_team_install(&catalog, "wrong-pin", "1.0.0", &[], &[], &[])
                .is_err()
        );

        // Cycle a -> b -> a refuses and writes nothing.
        let (before_depts, before_emps) = (
            scheduler.store().list_departments().unwrap().len(),
            scheduler.store().list_employees().unwrap().len(),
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
        let error = scheduler
            .company_team_install(&catalog, "cycle-a", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("cycle")),
            "{error:?}"
        );
        assert_eq!(
            scheduler.store().list_departments().unwrap().len(),
            before_depts
        );
        assert_eq!(
            scheduler.store().list_employees().unwrap().len(),
            before_emps
        );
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
    fn uninstall_pauses_schedules_installed_for_preexisting_employees_and_cancels_queued_runs() {
        let root = tempfile::tempdir().unwrap();
        let catalog = catalog(&root);
        let (scheduler, _db_dir) = scheduler();
        scheduler
            .store()
            .upsert_department(&department("eng", None))
            .unwrap();
        scheduler
            .store()
            .upsert_employee(&employee("emp-existing", "eng", None))
            .unwrap();
        write_bundle(
            &catalog,
            "existing-routine",
            "1.0.0",
            &[],
            &[],
            &[],
            &[routine("emp-existing")],
            None,
            None,
        );
        let (installed, departments) = scheduler
            .company_team_install(&catalog, "existing-routine", "1.0.0", &[], &[], &[])
            .unwrap();
        assert_eq!((installed, departments), (0, 0));
        let schedule = scheduler
            .store()
            .list_schedules(None)
            .unwrap()
            .into_iter()
            .find(|schedule| {
                schedule.employee_id.as_ref().map(EmployeeId::as_str) == Some("emp-existing")
            })
            .expect("installed routine");
        assert!(!schedule.paused);
        let queued = scheduler.run_now(&schedule.id).unwrap();
        assert_eq!(scheduler.run_row(&queued).unwrap().state, RunState::Queued);
        assert_eq!(
            scheduler
                .store()
                .catalog_schedules("existing-routine")
                .unwrap(),
            vec![schedule.id.clone()]
        );

        scheduler
            .company_team_uninstall("existing-routine")
            .unwrap();
        let paused = scheduler
            .store()
            .get_schedule(&schedule.id)
            .unwrap()
            .expect("schedule kept");
        assert!(paused.paused, "installed pre-existing schedule must pause");
        assert_eq!(
            scheduler.run_row(&queued).unwrap().state,
            RunState::Cancelled
        );
        let employee = scheduler
            .store()
            .get_employee(&EmployeeId::from("emp-existing"))
            .unwrap()
            .unwrap();
        assert!(employee.enabled, "pre-existing employee is not disabled");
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
            error.contains("reparse")
                || error.contains("symbolic link")
                || error.contains("escapes"),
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
        let (scheduler, _db_dir) = scheduler();
        let teams_root =
            std::fs::canonicalize(catalog.join(windagent_store::paths::TEAMS_CATALOG_DIR));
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
        let error = scheduler
            .company_team_install(&catalog, "include-escape", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("invalid team key")),
            "{error:?}"
        );
        assert!(scheduler.store().list_departments().unwrap().is_empty());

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
        let link = catalog
            .join(windagent_store::paths::TEAMS_CATALOG_DIR)
            .join("escaped");
        let target = outside_catalog
            .join(windagent_store::paths::TEAMS_CATALOG_DIR)
            .join("escaped");
        make_dir_link(&link, &target);
        let error = scheduler
            .company_team_install(&catalog, "escaped", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("escapes")),
            "{error:?}"
        );
        assert!(scheduler.store().list_departments().unwrap().is_empty());
        let _ = std::fs::remove_dir(&link);
    }

    #[test]
    fn budgets_and_unknown_account_owner_refuse_with_zero_rows() {
        let root = tempfile::tempdir().unwrap();
        let catalog = catalog(&root);
        let (scheduler, _db_dir) = scheduler();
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
        let error = scheduler
            .company_team_install(&catalog, "budgeted", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("budgets.json")),
            "{error:?}"
        );
        assert!(scheduler.store().list_departments().unwrap().is_empty());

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
        let error = scheduler
            .company_team_install(&catalog, "bad-owner", "1.0.0", &[], &[], &[])
            .unwrap_err();
        assert!(
            matches!(error, SchedulerError::InvalidParams(ref message) if message.contains("owner")),
            "{error:?}"
        );
        assert!(scheduler.store().list_employees().unwrap().is_empty());
        assert!(scheduler.store().list_connectors().unwrap().is_empty());
    }
}
