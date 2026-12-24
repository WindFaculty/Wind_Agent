//! Values that every layer speaks: identifiers, wire-safe integers, the chosen
//! model. No behaviour, no I/O, and no type that belongs to one domain.

mod id;
mod model;
mod number;
pub mod optional;
mod profile;

pub use id::*;
pub use model::ModelRef;
pub use number::SafeU64;
pub use profile::Profile;
