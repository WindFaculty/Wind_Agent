//! Observability foundation: structured logging, correlation propagation and
//! mandatory secret redaction (G01-05).
//!
//! Rules enforced here:
//! * every log record is structured (JSON or key-value text) and redacted;
//! * correlation IDs propagate through spans, never through ad-hoc strings;
//! * typed [`Secret`] values render as `[REDACTED]` in any formatting path.

pub mod logging;
pub mod redact;
pub mod testing;

pub use logging::{
    component_span, correlation_span, init, init_file, init_with_writer, LogDestination, LogFormat,
    LoggingError, LoggingGuard, LoggingInit,
};
pub use redact::{
    clear_registered_secrets, redact_text, redact_value, register_secret, Secret, REDACTED,
};
pub use testing::{in_correlation_scope, install_capture, log_component_event, LogCapture};
