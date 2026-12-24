//! Conversations of the host: open workspaces, sessions, their changes and the
//! helpers they start.
//!
//! [`sessions::Sessions`] is the layer; a [`sessions::SessionActor`] runs the
//! turns of one session. What the layers above add to a session comes in through
//! [`sessions::SessionHooks`].

pub mod browser;
pub mod changeset;
pub mod code;
pub mod files;
pub mod ports;
pub mod sessions;
pub mod subagents;
pub mod workspace;
