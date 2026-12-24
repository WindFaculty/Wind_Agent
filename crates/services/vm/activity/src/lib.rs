//! Timeline of what was done in a machine (`vm.activity.list`,
//! `vm.activity_added`): desktop actions, commands, the worker and
//! screenshots.
//!
//! An [`ActivityStore`] keeps the entries of each machine in a SQLite file,
//! newest first with keyset pages, filters by session, worker, category and
//! time, and broadcasts each new entry through [`ActivityStore::subscribe`].
//! Screenshots come in as bytes: the store saves them through a [`FrameStore`]
//! and keeps per machine at most [`MAX_ITEMS`] entries and [`MAX_FRAME_BYTES`]
//! of frames. Over a limit the oldest frames go first and their entries stay;
//! only when entries are still over the limit do the oldest entries go.
//!
//! Text typed or set with `Kind::Type { secret: true }` or
//! `Kind::SetValue { secret: true }` is never stored: only its length is kept,
//! in `text_len`. Every method that touches the database blocks on SQLite and
//! may be called from any thread; call it through `spawn_blocking` on the host.

mod store;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use store::{ActivityStore, StoreOptions};

/// Entries kept per machine.
pub const MAX_ITEMS: usize = 2000;
/// Frame bytes kept per machine.
pub const MAX_FRAME_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Click,
    DoubleClick,
    RightClick,
    /// Typing text; `secret` hides what was typed (a password field).
    Type {
        secret: bool,
    },
    PressKey,
    Hotkey,
    Scroll,
    /// Sets the value of a field; `secret` hides it (a password field).
    SetValue {
        secret: bool,
    },
    LaunchApp,
    FocusWindow,
    /// The agent read the windows of the desktop.
    Observe,
    Screenshot,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    /// Everything done on the desktop.
    Gui,
    Command,
}

impl Kind {
    pub fn category(self) -> Category {
        match self {
            Self::Command => Category::Command,
            _ => Category::Gui,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub activity_id: String,
    pub at_ms: u64,
    pub kind: Kind,
    /// Session that did it; a sub-agent has its own.
    pub session_id: String,
    /// Name of the agent or worker.
    pub worker: Option<String>,
    pub summary: String,
    /// What was typed, the keys pressed, the scroll direction or the command
    /// line. `None` when `kind` hides it as secret.
    pub text: Option<String>,
    /// Length of the hidden text of a secret `Kind::Type` or `Kind::SetValue`,
    /// in characters.
    pub text_len: Option<u32>,
    pub x: Option<u32>,
    pub y: Option<u32>,
    pub screen_width: Option<u32>,
    pub screen_height: Option<u32>,
    /// Id of the frame in the [`FrameStore`], if there is one.
    pub frame: Option<String>,
    pub ok: Option<bool>,
    pub tool_call_id: Option<String>,
    /// Set for a command; see `vm.exec.output`.
    pub exec_id: Option<String>,
    /// Exit code of a command; `None` while it runs or when it did not exit.
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewActivity {
    pub at_ms: u64,
    pub kind: Kind,
    pub session_id: String,
    pub worker: Option<String>,
    pub summary: String,
    pub text: Option<String>,
    pub x: Option<u32>,
    pub y: Option<u32>,
    pub screen_width: Option<u32>,
    pub screen_height: Option<u32>,
    pub ok: Option<bool>,
    pub tool_call_id: Option<String>,
    pub exec_id: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// Only what this session did.
    pub session_id: Option<String>,
    /// Only what this worker did.
    pub worker: Option<String>,
    pub category: Option<Category>,
    /// Earliest `at_ms` kept, included.
    pub from_ms: Option<u64>,
    /// Latest `at_ms` kept, included.
    pub to_ms: Option<u64>,
    /// `None` for the first page; otherwise a `next_cursor` of an earlier page.
    pub cursor: Option<String>,
    /// Default 50, at most 200.
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Newest first, by `(at_ms, activity_id)`.
    pub items: Vec<Activity>,
    pub next_cursor: Option<String>,
}

/// Keeps screenshot bytes outside the timeline database.
pub trait FrameStore: Send + Sync + 'static {
    /// Stores the bytes of one frame and returns its id.
    fn put(&self, bytes: &[u8]) -> std::io::Result<String>;
    /// Drops the frame with this id; an unknown id is ignored.
    fn remove(&self, id: &str);
}

#[derive(Debug)]
pub enum Error {
    Sqlite(windagent_db::rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    InvalidCursor,
    InvalidLimit,
    /// The database cannot be used by this version of the app.
    Database(windagent_db::DbError),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "lỗi cơ sở dữ liệu: {error}"),
            Self::Json(error) => write!(formatter, "lỗi mã hóa dữ liệu: {error}"),
            Self::Io(error) => write!(formatter, "lỗi kho ảnh: {error}"),
            Self::InvalidCursor => formatter.write_str("con trỏ phân trang không hợp lệ"),
            Self::InvalidLimit => formatter.write_str("limit phải lớn hơn 0"),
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

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
