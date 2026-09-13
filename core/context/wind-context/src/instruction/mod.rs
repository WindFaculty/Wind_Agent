//! Trusted instruction vocabulary and ordering.

mod scope;
mod set;

pub use scope::InstructionScope;
pub use set::{InstructionError, InstructionSet, InstructionSource};
