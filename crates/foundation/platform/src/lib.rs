//! Safe wrappers for every Win32 call used by WindAgent M1.
//!
//! This is the only crate allowed to contain `unsafe`. Callers get safe
//! functions, typed errors and zeroized secrets; no caller needs `unsafe`.

pub mod cpu;
pub mod cred;
pub mod dpapi;
pub mod edge;
pub mod error;
pub mod fs;
pub mod job;
pub mod link;
pub mod sandbox;
pub mod screen_capture;
pub mod supervisor;
pub mod time;
pub mod trace;

pub use cpu::system_cpu_time;
pub use error::PlatformError;
