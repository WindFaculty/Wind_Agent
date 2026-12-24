//! What the host calls: the organisation, its teams and its evaluations.

mod eval;
mod org;
mod team;

use std::sync::Arc;

use windagent_clock::Clock;
use windagent_company_api::{Department, EmployeeProfile, Goal, Project};
use windagent_types::Failure;

use crate::error::internal;
use crate::routines::Routines;
use crate::store::CompanyStore;

pub struct Company {
    store: Arc<CompanyStore>,
    routines: Arc<dyn Routines>,
    clock: Arc<dyn Clock>,
}

/// What an employee profile may name.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub acp_agents: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Org {
    pub departments: Vec<Department>,
    pub employees: Vec<EmployeeProfile>,
    pub goals: Vec<Goal>,
    pub projects: Vec<Project>,
}

impl Company {
    /// Fails evaluations a previous host left running.
    pub fn open(
        store: Arc<CompanyStore>,
        routines: Arc<dyn Routines>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Failure> {
        store
            .reconcile_eval_runs("host stopped")
            .map_err(internal)?;
        Ok(Self {
            store,
            routines,
            clock,
        })
    }

    pub fn store(&self) -> &Arc<CompanyStore> {
        &self.store
    }
}
