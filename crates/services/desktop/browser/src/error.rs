//! Errors of the browser; their type is part of the desktop contract.

pub use windagent_desktop_api::BrowserError;

pub(crate) fn platform(error: windagent_platform::PlatformError) -> BrowserError {
    BrowserError::Platform(error.to_string())
}
