//! Model routing policy: instance selection, provider-option agreement,
//! effective timeouts and bounded retry backoff.

pub mod backoff;
pub mod instance;
pub mod options;
pub mod timeouts;

pub use backoff::backoff_sleep;
pub use instance::select_instance;
pub use options::provider_options_protocol;
pub use timeouts::effective_timeouts;
