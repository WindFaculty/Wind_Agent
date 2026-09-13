//! Filesystem mechanics (P09).
//!
//! Capabilities own *path authority* (what may be touched); this module owns
//! *how* bytes are read and replaced. The handle-relative implementation opens
//! every path component relative to an already-verified parent handle so a
//! directory swapped for a reparse point after validation cannot redirect a
//! mutation (G04-02 TOCTOU).

pub mod atomic;
pub mod error;
pub mod handle_relative;

pub use atomic::write_atomic;
pub use error::FileOperationError;
pub use handle_relative::{
    read_relative, split_relative, verify_directories, write_atomic_relative,
};
