//! Turn execution: context assembly, model step, tool step, commits and the
//! coding loop.

pub mod duplicate_calls;
pub mod execute_turn;
pub mod execution_context;
pub mod execution_loop;
pub mod failure_commit;
pub mod model_step;
pub mod request_recovery;
pub mod response_commit;
pub mod run_state;
pub mod tool_step;
pub mod transition;
pub mod working_set_tracker;
