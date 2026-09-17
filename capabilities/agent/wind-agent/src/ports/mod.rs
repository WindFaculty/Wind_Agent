//! Ports the agent capability consumes from the composition root.
//!
//! The agent owns the turn state authority and completion semantics; the
//! composition root supplies persistence, model transport, context assembly,
//! tool dispatch, event publication and verification transport through these
//! interfaces. Nothing here mentions a concrete database, provider or OS API.

pub mod context_port;
pub mod event_publisher;
pub mod model_port;
pub mod mutation_gate;
pub mod session_reader;
pub mod tool_port;
pub mod turn_repository;
pub mod verification_targets;
pub mod verifier_port;
pub mod working_set_store;
