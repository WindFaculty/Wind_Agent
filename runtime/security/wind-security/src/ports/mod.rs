//! Persistence ports owned by the security capability (P13).
//!
//! The adapter implements these over SQLite; approval semantics stay here.

pub mod approval_store;

pub use approval_store::ApprovalStore;
