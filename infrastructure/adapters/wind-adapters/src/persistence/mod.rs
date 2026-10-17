//! Persistence adapters (P10): the only place that knows the SQLite schema.
//!
//! Repositories never commit and never decide lifecycle transitions: domain
//! and application services decide, repositories persist inside the caller's
//! unit of work. Modules are grouped by the capability the rows belong to.

pub mod agent;
pub mod artifacts;
pub mod backup;
pub mod control;
pub mod decision;
pub mod events;
pub mod identity;
pub mod integration;
pub mod model;
pub mod router_telemetry;
pub mod security;
pub mod session;
pub mod tooling;
pub mod verification;
pub mod workspace;

mod rows;

pub use agent::*;
pub use artifacts::*;
pub use backup::*;
pub use control::*;
pub use decision::*;
pub use events::*;
pub use identity::*;
pub use integration::*;
pub use model::*;
pub use router_telemetry::*;
pub use rows::require_foreign_key;
pub use security::*;
pub use session::*;
pub use tooling::*;
pub use verification::*;
pub use workspace::*;
