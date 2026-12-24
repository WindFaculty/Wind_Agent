use windagent_types::{ErrorCode, Failure};

pub(crate) fn invalid(message: impl Into<Box<str>>) -> Failure {
    Failure::new(ErrorCode::InvalidParams, message)
}

pub(crate) fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(ErrorCode::Internal, error.to_string())
}
