//! Budget limits and per-period spend (ADR-G4-002).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use windagent_gateway_api::{BudgetPeriod, BudgetScope, BudgetState, BudgetStatus};

pub const BUDGETS_STATUS: &str = "budgets/status";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetsStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetsStatusResult {
    pub budgets: Vec<BudgetStatus>,
}
