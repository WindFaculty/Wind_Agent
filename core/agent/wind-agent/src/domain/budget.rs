//! Hard limits of one coding turn (G04 §10).

/// Model/tool/repair/wall-clock budget for a single coding turn.
#[derive(Debug, Clone)]
pub struct CodingBudget {
    pub max_model_calls: u32,
    pub max_tool_calls: u32,
    pub max_repair_rounds: u32,
    pub max_wall_ms: u64,
}

impl Default for CodingBudget {
    fn default() -> Self {
        Self {
            max_model_calls: 12,
            max_tool_calls: 20,
            max_repair_rounds: 2,
            max_wall_ms: 15 * 60 * 1000,
        }
    }
}
