//! OS-specific process mechanics.

#[cfg(windows)]
pub mod windows;

#[cfg(not(windows))]
pub mod portable;
