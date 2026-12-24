//! The lowest layer of the host: the stores, the settings and what every layer
//! above works with.
//!
//! - [`base::Base`] owns the profile, the settings, the audit log, the events and
//!   the supervisor of child processes; [`work`] opens the database of the work
//!   domains.
//! - [`models::Models`] adds the model gateway: provider probes, automatic
//!   routing, the usage ledger and the safety judge.
//! - [`ports`] answers what the domains ask of this layer.

pub mod acp;
pub mod auto_routing;
pub mod base;
pub mod checkpoints;
pub mod models;
pub mod ports;
pub mod provider_probes;
pub mod safety;
pub mod session_config;
pub mod settings_check;
pub mod usage_ledger;
pub mod work;
