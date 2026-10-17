//! Wind adapters (P10/P13).
//!
//! Implements the durable side of every capability on top of
//! `wind-platform` mechanics: persistence repositories, durable event store,
//! command dispatch, provider HTTP adapters, concrete tools, secrets,
//! artifacts and the P17 code-intelligence index. Adapters own SQL/IO
//! mechanics; they never own business validity or transaction boundaries.

pub mod agent;
pub mod assets;
pub mod filesystem;
pub mod film;
pub mod intelligence;
pub mod meshy;
pub mod messaging;
pub mod persistence;
pub mod projects;
pub mod providers;
pub mod secrets;
pub mod tools;
