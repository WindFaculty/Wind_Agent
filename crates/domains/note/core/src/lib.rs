//! Notes pinned to a file or a passage of it (`change.note.*`).
//!
//! A [`Note`] anchors to a line range ([`Anchor::Line`]) or a quote
//! ([`Anchor::Quote`]). A line anchor carries the text of its lines and a few
//! lines of context, captured with [`LineAnchor::capture`], so [`locate`] can
//! follow it when lines are inserted above. [`NoteStore`] keeps notes in a
//! SQLite file and returns what changed for the host to publish; [`locate`] is
//! pure.
//!
//! [`locate`] tries, in order: the quote with its whole prefix and suffix, the
//! quote with the closest context, and an approximate match for text where a
//! few words changed. When several places fit equally it returns [`Lost`]
//! instead of guessing. A `selector` is kept for HTML pages but not used on
//! plain text. Every store method blocks on SQLite and may be called from any
//! thread; call it through `spawn_blocking` on the host.

mod locate;
mod store;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use locate::{FUZZY_THRESHOLD, locate};
pub use store::{FileMark, NoteStore};

/// Context lines kept on each side of a line anchor.
pub const LINE_CONTEXT: usize = 3;

/// Lines are counted from 1 and both ends are included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    pub start_line: u64,
    pub end_line: u64,
}

/// A passage that the user selected in a file, kept so that it can be found
/// again after edits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextQuote {
    /// The selected text as shown, without markup.
    pub exact: String,
    /// A few words before and after, to tell equal passages apart.
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    /// CSS selector of the element, for a page shown as HTML.
    pub selector: Option<String>,
}

/// A line range with the text it pointed at when the anchor was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAnchor {
    pub range: LineRange,
    /// The anchored lines, in file order.
    pub lines: Vec<String>,
    /// Up to [`LINE_CONTEXT`] lines before the range, nearest last.
    pub before: Vec<String>,
    /// Up to [`LINE_CONTEXT`] lines after the range, nearest first.
    pub after: Vec<String>,
}

impl LineAnchor {
    /// Captures `range` (1-based, both ends included) and its context from
    /// `text`. A range outside the text captures no lines.
    pub fn capture(text: &str, range: LineRange) -> Self {
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();
        let empty = Self {
            range,
            lines: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
        };
        if range.start_line == 0 || range.end_line < range.start_line {
            return empty;
        }
        let Ok(start) = usize::try_from(range.start_line - 1) else {
            return empty;
        };
        if start >= total {
            return empty;
        }
        let end = usize::try_from(range.end_line)
            .unwrap_or(usize::MAX)
            .min(total);
        let copy = |slice: &[&str]| slice.iter().map(|line| (*line).to_owned()).collect();
        let before_from = start.saturating_sub(LINE_CONTEXT);
        let after_to = end.saturating_add(LINE_CONTEXT).min(total);
        Self {
            range,
            lines: copy(&lines[start..end]),
            before: copy(&lines[before_from..start]),
            after: copy(&lines[end..after_to]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Anchor {
    Line(LineAnchor),
    Quote(TextQuote),
}

/// Where an anchor sits in the text now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Located {
    /// The lines that hold the anchor now, 1-based, both ends included.
    pub range: LineRange,
    /// `true` when the anchor is not where it was: a line anchor on another
    /// line range, or a quote found without its whole context.
    pub moved: bool,
}

/// The anchor cannot be found or fits several places equally well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub note_id: String,
    pub workspace_id: String,
    /// Change set the note was written on, when it is about a diff.
    pub change_id: Option<String>,
    pub path: String,
    pub anchor: Anchor,
    pub body: String,
    pub resolved: bool,
    /// `true` when the anchored lines or text can no longer be found; the
    /// note is kept.
    pub outdated: bool,
    pub revision: u64,
    pub created_ms: u64,
    pub updated_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewNote {
    pub workspace_id: String,
    pub change_id: Option<String>,
    pub path: String,
    pub anchor: Anchor,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListQuery {
    pub workspace_id: String,
    /// Only notes on this file.
    pub path: Option<String>,
    /// Only notes of this change set.
    pub change_id: Option<String>,
}

/// What [`NoteStore::relocate`] did with a note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relocation {
    pub note: Note,
    /// `true` when `outdated` or the line range of the anchor changed and the
    /// note was saved as updated.
    pub changed: bool,
}

#[derive(Debug)]
pub enum Error {
    Sqlite(windagent_db::rusqlite::Error),
    Json(serde_json::Error),
    NotFound,
    Conflict {
        expected: u64,
        actual: u64,
    },
    /// The database cannot be used by this version of the app.
    Database(windagent_db::DbError),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "lỗi cơ sở dữ liệu: {error}"),
            Self::Json(error) => write!(formatter, "lỗi mã hóa neo: {error}"),
            Self::NotFound => formatter.write_str("không tìm thấy ghi chú"),
            Self::Conflict { expected, actual } => {
                write!(formatter, "phiên bản ghi chú là {actual}, cần {expected}")
            }
            Self::Database(error) => write!(formatter, "lỗi cơ sở dữ liệu: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<windagent_db::rusqlite::Error> for Error {
    fn from(error: windagent_db::rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<windagent_db::DbError> for Error {
    fn from(error: windagent_db::DbError) -> Self {
        Self::Database(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}
