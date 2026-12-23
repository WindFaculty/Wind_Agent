//! Value types shared by every namespace.

use serde::{Deserialize, Deserializer};
use windagent_api_macros::dto;
pub use windagent_types::*;

/// Deserialiser that `#[dto]` puts on `Option` fields: absent is fine, `null` is not.
pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Position in one topic. Pass it as `since` to continue without a gap.
#[dto]
pub struct Watermark {
    pub epoch: String,
    pub seq: SafeU64,
}

/// Identifies one version of a file on disk.
#[dto]
pub struct FileVersion {
    pub sha256: String,
    pub size: SafeU64,
    pub mtime_ms: SafeU64,
}

/// Lines are counted from 1 and both ends are included.
#[dto]
pub struct LineRange {
    pub start_line: SafeU64,
    pub end_line: SafeU64,
}

/// A passage that the user selected in a file, kept so that it can be found again after edits.
#[dto]
pub struct TextQuote {
    /// The selected text as shown, without markup.
    pub exact: String,
    /// A few words before and after, to tell equal passages apart.
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    /// CSS selector of the element, for a page shown as HTML.
    pub selector: Option<String>,
}

/// Result of a command that returns nothing.
#[dto]
pub struct Empty {}

/// Accepted long-running work: follow topic `job:<job_id>` or call `job.get`.
#[dto]
pub struct JobAccepted {
    pub job_id: JobId,
}
