//! Where WindAgent keeps things on disk: the layout of a profile and of a
//! workspace's own folder, the store of objects kept by their hash, one way to write
//! a file whole, and one spelling of a
//! path to compare by.

mod atomic;
mod key;
mod objects;
mod paths;

pub use atomic::write_atomic;
pub use key::normalize_path;
pub use objects::{ObjectMeta, ObjectStore};
pub use paths::*;
