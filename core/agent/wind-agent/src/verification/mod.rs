//! Deterministic verification (G04-11): model text never marks a task
//! complete; every criterion runs through the tool pipeline and is persisted.

pub mod plan;
pub mod runner;

pub use plan::command_plan;
pub use runner::VerificationRunner;
