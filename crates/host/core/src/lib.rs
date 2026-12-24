//! The whole host as one value, [`state::HostState`], and how it starts, recovers
//! and stops.
//!
//! [`boot`] opens the layers from the bottom up, [`wiring`] connects them where a
//! lower one has to call a higher one. [`conversation`] and [`setting`] are the
//! operations that need more than one layer.

pub mod boot;
pub mod conversation;
pub mod git_sessions;
pub mod recovery;
pub mod setting;
pub mod state;
pub mod wiring;
