//! Resource identity, leases and capacity admission (WA04.P3).
//!
//! ```text
//! identity   canonical global resource keys (no aliases)
//! lease      all-or-nothing resource leases, fencing token, deadlock detect
//! admission  finite-capacity admission for GPU/encoder/disk
//! ```

pub mod admission;
pub mod identity;
pub mod lease;

pub use admission::{AdmissionError, CapacityLedger};
pub use identity::{canonicalize, ResourceError, ResourceKey, ResourceKind};
pub use lease::{
    LeaseGrant, LeaseHoldState, LeaseRequest, ResourceArbiter, ResourceConflict, ResourceLease,
    ResourceScope,
};
