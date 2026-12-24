//! The virtual company: departments, employees, goals, tasks and evals.
//!
//! Types only; the service is `windagent_company::Company`.

mod company;
mod review;
mod settings;

pub use company::*;
pub use review::*;
pub use settings::*;
