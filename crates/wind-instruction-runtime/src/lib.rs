//! Instruction runtime compatibility bridge (P08).
//!
//! The instruction vocabulary moved to `core/context/wind-context`
//! (`instruction/`). This crate only re-exports the same API so pre-P08 callers
//! keep compiling; it is removed at P13 once every caller imports
//! `wind-context` directly.
//!
//! Explicit re-exports only: no logic, no glob re-exports.

pub use wind_context::{InstructionError, InstructionScope, InstructionSet, InstructionSource};
