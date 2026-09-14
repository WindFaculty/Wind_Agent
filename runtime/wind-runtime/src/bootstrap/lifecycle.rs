//! Application lifecycle states and transition rules.

use crate::bootstrap::error::AppError;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AppState {
    Bootstrapping,
    Ready,
    ShuttingDown,
    Stopped,
    Failed,
}

impl AppState {
    pub const ALL: [AppState; 5] = [
        AppState::Bootstrapping,
        AppState::Ready,
        AppState::ShuttingDown,
        AppState::Stopped,
        AppState::Failed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            AppState::Bootstrapping => "BOOTSTRAPPING",
            AppState::Ready => "READY",
            AppState::ShuttingDown => "SHUTTING_DOWN",
            AppState::Stopped => "STOPPED",
            AppState::Failed => "FAILED",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, AppState::Stopped | AppState::Failed)
    }

    pub const fn can_transition_to(self, next: AppState) -> bool {
        match (self, next) {
            (AppState::Bootstrapping, AppState::Ready) => true,
            (AppState::Bootstrapping, AppState::Failed) => true,
            (AppState::Ready, AppState::ShuttingDown) => true,
            (AppState::Ready, AppState::Failed) => true,
            (AppState::ShuttingDown, AppState::Stopped) => true,
            (AppState::ShuttingDown, AppState::Failed) => true,
            // Idempotent repeats keep shutdown deterministic.
            (AppState::Stopped, AppState::Stopped) => true,
            (AppState::Failed, AppState::Failed) => true,
            _ => false,
        }
    }

    pub fn transition(self, next: AppState) -> Result<AppState, AppError> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(AppError::InvalidLifecycle {
                from: self,
                to: next,
            })
        }
    }
}

impl fmt::Display for AppState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_matrix_is_enforced() {
        assert_eq!(
            AppState::Bootstrapping.transition(AppState::Ready).unwrap(),
            AppState::Ready
        );
        assert!(AppState::Stopped.transition(AppState::Ready).is_err());
        assert!(AppState::Failed.transition(AppState::ShuttingDown).is_err());
        assert_eq!(
            AppState::Stopped.transition(AppState::Stopped).unwrap(),
            AppState::Stopped
        );
        assert!(AppState::Ready.transition(AppState::Bootstrapping).is_err());
    }
}
