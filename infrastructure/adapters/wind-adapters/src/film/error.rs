//! Typed failures for the Film Studio domain core.

use thiserror::Error;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum FilmError {
    #[error("film {0} was not found")]
    NotFound(String),
    #[error("stage {stage_id} was not found in film {film_id}")]
    StageNotFound { film_id: String, stage_id: String },
    #[error("invalid film request: {0}")]
    Invalid(String),
    /// No usable DaVinci Resolve lane on this machine (desktop/12).
    #[error("davinci edit unavailable: {0}")]
    Unavailable(String),
    /// A selected Resolve lane failed after being chosen (desktop/12).
    #[error("davinci edit lane failed: {0}")]
    Edit(String),
    #[error("film storage error: {0}")]
    Storage(#[from] StorageError),
}
