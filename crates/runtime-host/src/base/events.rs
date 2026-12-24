//! What the host itself tells; every domain declares its own events.

use windagent_types::Event;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryProgress {
    pub phase: String,
    pub done: u64,
    pub total: u64,
}

impl Event for RecoveryProgress {}

/// The search index is being rebuilt or became ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexRebuild {
    pub ready: bool,
    pub percent: u64,
}

impl Event for IndexRebuild {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// An incident of the host that the user should know about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub level: NoticeLevel,
    pub message: String,
}

impl Event for Notice {}
