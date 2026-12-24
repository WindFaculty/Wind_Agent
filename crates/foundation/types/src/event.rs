use std::any::Any;
use std::fmt::Debug;

/// Something that has happened, told through `windagent-events`. The trait is
/// here so that the api crate of a domain can mark its events.
pub trait Event: Any + Debug + Send + Sync {}
