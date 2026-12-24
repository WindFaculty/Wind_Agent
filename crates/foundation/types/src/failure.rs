use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ErrorCode;

/// Why an operation was refused: a code the client can act on and one
/// sentence for the person. Domains return this; each API turns it into its
/// own error at the edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: ErrorCode,
    pub message: Box<str>,
}

impl Failure {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<Box<str>>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// The usual sentence for the code, when there is nothing better to say.
impl From<ErrorCode> for Failure {
    fn from(code: ErrorCode) -> Self {
        let message = code.default_message();
        Self::new(code, message)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}
