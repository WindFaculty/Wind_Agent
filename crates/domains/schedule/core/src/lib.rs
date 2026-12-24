//! Schedules: what runs when, and turning a due time into one queued run.
//!
//! The queue belongs to the domain that runs the work, in the same database
//! file, because a schedule moves to its next slot in the transaction that
//! queues the run. This crate reaches the queue only through [`RunSink`].

mod error;
mod look_around;
mod store;
mod timetable;
mod timing;

pub use error::ScheduleError;
pub use look_around::LookAroundStore;
pub use store::{
    MaterializeOutcome, RunNowOutcome, RunSink, SECRET_PROMPT_WARNING, ScheduleRow, ScheduleStore,
    insert_schedule, is_open,
};
pub use timetable::{Due, Timetable};
pub use timing::{first_due, validate};
