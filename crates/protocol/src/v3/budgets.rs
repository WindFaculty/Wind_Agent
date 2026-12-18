//! Budget limits and per-period spend (ADR-G4-002).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;

pub const BUDGETS_STATUS: &str = "budgets/status";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Total,
    Provider,
    /// Only calls carrying the background call-context tag count (DES-G5-309).
    Background,
    /// Company-tier hierarchical scopes (Phase 6); match `scope_id`.
    Department,
    Project,
    Employee,
    Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BudgetPeriod {
    Day,
    Month,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BudgetState {
    Ok,
    Warn,
    Exceeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetStatus {
    pub id: String,
    pub scope: BudgetScope,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub provider_id: Option<ProviderId>,
    /// Company tier id targeted by Department/Project/Employee/Task scopes.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub scope_id: Option<String>,
    pub period: BudgetPeriod,
    /// Decimal strings; the host never rounds money internally.
    pub limit_usd: String,
    pub spent_usd: String,
    pub reserved_usd: String,
    pub state: BudgetState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetsStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetsStatusResult {
    pub budgets: Vec<BudgetStatus>,
}
