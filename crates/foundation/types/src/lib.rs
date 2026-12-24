//! Values that every layer speaks: identifiers, wire-safe integers, the chosen
//! model. No behaviour, no I/O, and no type that belongs to one domain.

mod error;
mod event;
mod failure;
mod id;
mod model;
mod number;
pub mod optional;
mod profile;
mod run;
mod version;

pub use error::{ErrorCode, PlanNotExecutableReason};
pub use event::Event;
pub use failure::Failure;
pub use id::*;
pub use model::ModelRef;
pub use number::SafeU64;
pub use profile::Profile;
pub use run::RunState;
pub use version::VersionToken;
