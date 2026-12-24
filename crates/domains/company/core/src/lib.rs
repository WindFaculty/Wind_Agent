//! The virtual company: departments and employees, the goals they work on,
//! the tasks a goal breaks into, reviews, installable teams and evaluations.
//!
//! [`Company`] is what the host calls. A task runs as an orchestration task;
//! this crate keeps the company's side of it ([`store::tasks`]) and decides
//! who does it, what they are told and what a verdict leads to. Schedules and
//! runs belong to other domains and are reached through [`Routines`].

pub mod bundle;
pub mod context;
pub mod demo;
pub mod docs;
pub mod employee;
mod error;
pub mod files;
pub mod goal;
pub mod heartbeat;
pub mod org;
pub mod plan;
pub mod prompt;
pub mod review;
mod routines;
mod service;
pub mod store;
pub mod submission;
pub mod suite;
pub mod task;

pub use routines::{Reach, Routines};
pub use service::{Company, Known, Org};
pub use store::CompanyStore;
