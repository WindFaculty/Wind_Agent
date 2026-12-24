//! Coordinators and their workers, and the run queue that feeds them.
//!
//! [`runs::Runs`] is the queue, [`orchestration`] starts workers, passes their
//! questions and results on and wakes the coordinator, [`desktop`] lets a worker
//! drive this computer.

pub mod desktop;
pub mod orchestration;
pub mod ports;
pub mod runs;
