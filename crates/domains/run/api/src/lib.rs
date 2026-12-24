//! Runs: the ledger of background work, its approvals and activity.
//!
//! Types only so far; the service trait joins them when the domain moves here.

mod manager;
mod new_run;

pub use manager::*;
pub use new_run::NewRun;
