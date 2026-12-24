//! What a department, an employee and a connector account must look like
//! before they are stored.

use windagent_company_api::{ConnectorAccount, Department, EmployeeProfile};
use windagent_types::{DepartmentId, EmployeeId};

/// Validates a department upsert against the stored departments and
/// recomputes `path` host-side (parent path + "/" + id; root path is
/// the id). The client-supplied path is never trusted. A parent chain
/// that loops back to this department (or that contains a loop at all)
/// is rejected, as is a missing parent.
pub fn validated_department(
    input: &Department,
    departments: &[Department],
) -> Result<Department, String> {
    if input.id.as_str().trim().is_empty() {
        return Err("department id must not be empty".to_string());
    }
    if input.name.trim().is_empty() {
        return Err("department name must not be empty".to_string());
    }
    let find = |id: &DepartmentId| departments.iter().find(|dept| &dept.id == id);
    let Some(parent_id) = &input.parent_id else {
        let mut validated = input.clone();
        validated.path = input.id.as_str().to_string();
        return Ok(validated);
    };
    if parent_id == &input.id {
        return Err(format!("department {} cannot be its own parent", input.id));
    }
    let Some(parent) = find(parent_id) else {
        return Err(format!("unknown parent department {parent_id}"));
    };
    // Walk the parent chain: it must terminate at a root without
    // revisiting this department (cycle) or any department (loop).
    let mut visited = vec![input.id.clone()];
    let mut current = parent.clone();
    loop {
        if visited.contains(&current.id) {
            return Err(format!(
                "department {} would create a parent cycle at {}",
                input.id, current.id
            ));
        }
        visited.push(current.id.clone());
        let Some(next_id) = &current.parent_id else {
            break;
        };
        let Some(next) = find(next_id) else {
            return Err(format!("unknown parent department {next_id}"));
        };
        current = next.clone();
    }
    let mut validated = input.clone();
    validated.path = format!("{}/{}", parent.path, input.id);
    Ok(validated)
}

/// Validates an employee upsert against stored departments/employees
/// and the host's known catalogs (skill names, configured MCP server
/// ids, ACP agent ids). Every rejection names the offending id.
pub fn validate_employee(
    input: &EmployeeProfile,
    departments: &[Department],
    employees: &[EmployeeProfile],
    known_skills: &[String],
    known_mcp_servers: &[String],
    known_acp_agents: &[String],
) -> Result<(), String> {
    if input.id.as_str().trim().is_empty() {
        return Err("employee id must not be empty".to_string());
    }
    if input.name.trim().is_empty() {
        return Err("employee name must not be empty".to_string());
    }
    let department = departments
        .iter()
        .find(|dept| dept.id == input.department_id)
        .ok_or_else(|| format!("unknown department {}", input.department_id))?;
    if !department.enabled {
        return Err(format!("department {} is disabled", input.department_id));
    }
    if let Some(manager_id) = &input.reports_to {
        if manager_id == &input.id {
            return Err(format!("employee {} cannot report to itself", input.id));
        }
        // Walk the manager chain (input's new link applied): it must
        // never reach this employee, and must not loop.
        let mut visited: Vec<EmployeeId> = Vec::new();
        let mut current_id = manager_id.clone();
        let mut first = true;
        loop {
            if current_id == input.id {
                return Err(format!(
                    "employee {} would create a reports_to cycle",
                    input.id
                ));
            }
            if visited.contains(&current_id) {
                return Err(format!(
                    "employee {} reports_to chain contains a cycle at {current_id}",
                    input.id
                ));
            }
            visited.push(current_id.clone());
            let manager = employees
                .iter()
                .find(|employee| employee.id == current_id)
                .filter(|employee| employee.id != input.id)
                .ok_or_else(|| format!("unknown manager {current_id}"))?;
            if first && !manager.enabled {
                return Err(format!("manager {current_id} is disabled"));
            }
            first = false;
            let Some(next_id) = &manager.reports_to else {
                break;
            };
            current_id = next_id.clone();
        }
    }
    for skill in &input.skills {
        if !known_skills.iter().any(|known| known == skill) {
            return Err(format!("unknown skill id \"{skill}\""));
        }
    }
    for server in &input.mcp_servers {
        if !known_mcp_servers.iter().any(|known| known == server) {
            return Err(format!("unknown mcp server id \"{server}\""));
        }
    }
    for agent in &input.acp_agents {
        if !known_acp_agents.iter().any(|known| known == agent) {
            return Err(format!("unknown acp agent id \"{agent}\""));
        }
    }
    Ok(())
}

/// Validates a connector account row (`company/connector/upsert` and
/// catalog `accounts.json`): id, label and credential target are required;
/// the secret itself stays in the credential store.
pub fn validate_connector_account(input: &ConnectorAccount) -> Result<(), String> {
    if input.id.trim().is_empty() {
        return Err("connector account id must not be empty".to_string());
    }
    if input.label.trim().is_empty() {
        return Err("connector account label must not be empty".to_string());
    }
    if input.credential_target.trim().is_empty() {
        return Err("connector account credential_target must not be empty".to_string());
    }
    Ok(())
}

/// Validates the connector account ids referenced by an employee profile.
pub fn validate_connector_refs(
    input: &EmployeeProfile,
    known_connector_accounts: &[String],
) -> Result<(), String> {
    for account in &input.connector_accounts {
        if !known_connector_accounts
            .iter()
            .any(|known| known == account)
        {
            return Err(format!("unknown connector account id \"{account}\""));
        }
    }
    Ok(())
}
