//! Catalog errors.

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CatalogError {
    #[error("model {0:?} is not in the catalog")]
    UnknownModel(String),
    #[error("provider {0:?} is not in the catalog")]
    UnknownProvider(String),
    #[error("model {0:?} belongs to provider {1:?} which is not registered")]
    DanglingProvider(String, String),
    #[error("duplicate catalog id {0:?}")]
    DuplicateId(String),
    #[error("catalog entry {0:?}: {1}")]
    InvalidEntry(String, String),
}
