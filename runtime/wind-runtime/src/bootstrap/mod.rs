//! Runtime bootstrap: configuration, lifecycle, logging and process identity.
//!
//! The bootstrap sequence (G01-06 §16.1) is unchanged from the pre-P12
//! composition root; only its owner moved:
//!
//! ```text
//! load environment -> load configuration -> validate configuration
//!   -> initialize observability -> validate application dependencies
//!   -> construct app -> READY
//! ```
//!
//! If any step fails, startup stops and the state becomes FAILED; no runtime
//! service is started halfway.

pub mod app;
pub mod error;
pub mod id_source;
pub mod lifecycle;

pub use app::{App, AppDependencies, AppOptions, LoggingMode};
pub use error::AppError;
pub use id_source::SystemIdSource;
pub use lifecycle::AppState;
