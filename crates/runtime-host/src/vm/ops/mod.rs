//! What a client can do with the machines: one function per operation, called by
//! every API version. `machine` and `shared` also hold the status they report.

pub(crate) mod display;
pub(crate) mod exec;
pub(crate) mod machine;
pub(crate) mod shared;
pub(crate) mod sync;
pub(crate) mod upkeep;
