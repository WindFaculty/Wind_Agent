//! What a client can do with the machines: one function per operation, called by
//! every API version. Each finds the session and the machine it works in, then
//! asks the service.

use windagent_types::{ErrorCode, Failure};

pub mod display;
pub mod exec;
pub mod machine;
pub mod shared;
pub mod sync;
pub mod upkeep;

/// What went wrong in a shared machine is for the log only.
fn logged(what: impl std::fmt::Display) -> impl FnOnce(String) -> Failure {
    move |error| {
        eprintln!("windagent-runtime-host: {what} lỗi: {error}");
        ErrorCode::Internal.into()
    }
}
