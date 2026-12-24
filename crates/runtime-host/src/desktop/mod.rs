//! Acting on the Windows desktop: the commands, the judge that says which of
//! them may run, and the service that workers use. The assistant uses the same
//! commands and the same judge.

pub(crate) mod commands;
pub(crate) mod decide;
pub(crate) mod gate;
pub mod worker;
