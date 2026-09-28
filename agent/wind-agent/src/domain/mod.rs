//! Pure agent domain vocabulary.
//!
//! Nothing in this folder depends on the execution, completion, termination,
//! verification, recovery or cancellation capabilities. Those layers depend on
//! the domain, never the other way around.
//!
//! Two kinds of thing live here, and the split is by *rule* vs *data*:
//!
//! | Module | Holds |
//! |---|---|
//! | [`state`] | turn-path lifecycle vocabulary: `TurnState`, `TurnPhase`, `VerificationState` |
//! | [`delegation_state`] | delegated-work vocabulary: `TaskState`, `AgentStrategy`, `AgentState` |
//! | [`evidence`] | the fixed `L1 > L2 > L3` trust rule for curated evidence |
//! | [`turn`] / [`turn_state`] | turn creation inputs, and the transition *rules* |
//! | [`budget`] / [`loop_policy`] / [`agent`] | loop budget, loop policy, agent config |

pub mod agent;
pub mod budget;
pub mod delegation_state;
pub mod evidence;
pub mod loop_policy;
pub mod state;
pub mod turn;
pub mod turn_state;
pub mod verification;
