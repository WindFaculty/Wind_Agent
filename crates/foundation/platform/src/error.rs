use std::{fmt, io};

/// A Win32 or platform failure. The message is derived from the OS error text
/// and never from secret material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformError {
    op: &'static str,
    code: Option<u32>,
    message: String,
}

impl PlatformError {
    pub fn new(op: &'static str, code: Option<u32>, message: impl Into<String>) -> Self {
        Self {
            op,
            code,
            message: message.into(),
        }
    }

    pub fn invalid_argument(op: &'static str, message: impl Into<String>) -> Self {
        Self::new(op, None, message)
    }

    /// The raw Win32 error code, when the failure came from an OS call.
    pub fn win32_code(&self) -> Option<u32> {
        self.code
    }

    pub fn op(&self) -> &'static str {
        self.op
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    #[cfg(windows)]
    pub(crate) fn from_last_error(op: &'static str) -> Self {
        // SAFETY: GetLastError has no preconditions and reads thread-local state.
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        Self::new(
            op,
            Some(code),
            io::Error::from_raw_os_error(code as i32).to_string(),
        )
    }

    #[cfg(not(windows))]
    pub(crate) fn unsupported(op: &'static str) -> Self {
        Self::new(op, None, "not supported on this platform")
    }
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(
                f,
                "{} failed (Win32 error {code}): {}",
                self.op, self.message
            ),
            None => write!(f, "{} failed: {}", self.op, self.message),
        }
    }
}

impl std::error::Error for PlatformError {}

impl From<PlatformError> for io::Error {
    fn from(error: PlatformError) -> Self {
        match error.code {
            Some(code) => io::Error::from_raw_os_error(code as i32),
            None => io::Error::other(error.to_string()),
        }
    }
}
