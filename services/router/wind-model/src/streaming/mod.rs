//! Stream normalization and commitment (G03-08/G03-10).
//!
//! Invariants preserved from G04 (P00 → P05):
//! * reasoning is stream activity but never user-visible content and never
//!   commits the stream;
//! * exactly one terminal stream outcome (a response, or one terminal error)
//!   is surfaced per logical request.

pub mod assembler;

pub use assembler::{estimated_tokens, StreamAssembler};
