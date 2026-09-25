//! Execution semantics owned by the tool capability: attempt budgets and
//! result normalization. Physical execution (filesystem, processes) lives in
//! adapters/platform; timeout/output policy travels with the descriptor.

pub mod budget;
pub mod normalize_result;

pub use budget::{AttemptBudget, AttemptBudgetError};
pub use normalize_result::{
    bound_output, collect_artifact_refs, effect_tag, execution_tag, MAX_RESULT_DATA_BYTES,
};
