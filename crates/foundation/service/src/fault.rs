//! Why a call to a service failed.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The call itself failed, apart from any error the service answers with. The
/// error type of every method is made from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallError {
    /// The service was not reached: nothing has happened.
    Unavailable(String),
    /// The service stopped before it answered. The work may be done in part, so
    /// a caller must not repeat it on its own when it has an effect.
    Lost(String),
    /// The two sides do not understand each other.
    Broken(String),
}

impl fmt::Display for CallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(reason) => write!(formatter, "service not available: {reason}"),
            Self::Lost(reason) => write!(formatter, "service stopped before it answered: {reason}"),
            Self::Broken(reason) => write!(formatter, "service call failed: {reason}"),
        }
    }
}

impl std::error::Error for CallError {}

impl From<CallError> for String {
    fn from(error: CallError) -> Self {
        error.to_string()
    }
}

/// The person reads that the service is away; the log keeps why.
impl From<CallError> for windagent_types::Failure {
    fn from(error: CallError) -> Self {
        use windagent_types::ErrorCode;
        eprintln!("windagent-service: {error}");
        match error {
            CallError::Unavailable(_) => ErrorCode::ServiceUnavailable.into(),
            CallError::Lost(_) => Self::new(
                ErrorCode::ServiceUnavailable,
                "Dịch vụ nền dừng giữa chừng. Việc này có thể đã làm được một phần; hãy kiểm tra trước khi thử lại.",
            ),
            CallError::Broken(_) => ErrorCode::Internal.into(),
        }
    }
}

/// What a call ends with when it does not succeed.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The service answered with its own error.
    Answer(Value),
    Call(CallError),
}

impl From<CallError> for Failure {
    fn from(error: CallError) -> Self {
        Self::Call(error)
    }
}
