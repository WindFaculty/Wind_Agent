//! What a client can do with the machines: one function per operation, called by
//! every API version. `machine` and `shared` also hold the status they report.

pub mod display;
pub mod exec;
pub mod machine;
pub mod shared;
pub mod sync;
pub mod upkeep;
