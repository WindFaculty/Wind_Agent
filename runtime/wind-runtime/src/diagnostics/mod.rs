//! Diagnostics: read-only health checks and canonical schema generation.
//!
//! Doctor never creates, migrates or locks storage; schema generation is a
//! pure function over the capability-owned schema definitions.

pub mod doctor;
pub(crate) mod doctor_gates;
pub mod schema;

pub use doctor::{run_doctor, Check, CheckStatus, DoctorOptions, DoctorReport};
