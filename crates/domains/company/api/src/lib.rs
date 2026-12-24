//! The virtual company: departments, employees, goals, tasks and evals.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod company;
mod settings;

pub use company::*;
pub use settings::*;
