//! Notifications the new interface shows (`notification.list`,
//! `notification.read`, topic `notification`).
//!
//! A [`NotificationStore`] keeps the newest notifications in a SQLite file and
//! returns what changed, so the host can publish `notification.added` and
//! `notification.updated`; the crate never publishes anything itself. Add one
//! with [`add`](NotificationStore::add), read pages with
//! [`list`](NotificationStore::list), mark them read with
//! [`mark_read`](NotificationStore::mark_read) or
//! [`mark_all_read`](NotificationStore::mark_all_read), and mark them resolved
//! with [`resolve_key`](NotificationStore::resolve_key) or
//! [`resolve_target`](NotificationStore::resolve_target) when their cause is
//! gone.
//!
//! Every method that touches the database blocks on SQLite and may be called
//! from any thread; call it through `spawn_blocking` on the host.

mod store;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use store::NotificationStore;

/// Notifications kept at most; the oldest go first.
pub const MAX_NOTIFICATIONS: usize = 500;
/// How long a notification is kept after it was created or refreshed.
pub const RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
    ActionNeeded,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::ActionNeeded => "action_needed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "info" => Some(Self::Info),
            "success" => Some(Self::Success),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            "action_needed" => Some(Self::ActionNeeded),
            _ => None,
        }
    }
}

/// What to open when the notification is clicked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    Approval {
        approval_id: String,
        session_id: Option<String>,
    },
    Session {
        session_id: String,
    },
    Worker {
        orchestration_run_id: String,
        worker_id: String,
    },
    Provider {
        provider_id: String,
    },
    Machine {
        vm_id: String,
    },
    File {
        workspace_id: String,
        path: String,
    },
    Run {
        run_id: String,
    },
    Job {
        job_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub notification_id: String,
    pub level: Level,
    pub title: String,
    pub body: Option<String>,
    pub workspace_id: Option<String>,
    pub target: Option<Target>,
    pub created_ms: u64,
    pub read: bool,
    pub resolved: bool,
}

/// A notification to add. With a `key`, an existing notification carrying the
/// same key is updated in place instead of a second one being added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewNotification {
    pub key: Option<String>,
    pub level: Level,
    pub title: String,
    pub body: Option<String>,
    pub workspace_id: Option<String>,
    pub target: Option<Target>,
}

impl NewNotification {
    pub fn new(level: Level, title: impl Into<String>) -> Self {
        Self {
            key: None,
            level,
            title: title.into(),
            body: None,
            workspace_id: None,
            target: None,
        }
    }
}

/// Which notifications the user wants, mirroring the `notification` settings
/// section. `ActionNeeded` needs `needs_decision`, `Error` needs `failed`,
/// `Success` needs `done`; `Info` and `Warning` are always kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub needs_decision: bool,
    pub failed: bool,
    pub done: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            needs_decision: true,
            failed: true,
            done: true,
        }
    }
}

impl Settings {
    pub fn allows(&self, level: Level) -> bool {
        match level {
            Level::ActionNeeded => self.needs_decision,
            Level::Error => self.failed,
            Level::Success => self.done,
            Level::Info | Level::Warning => true,
        }
    }
}

/// What was stored, for the host to publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A notification that did not exist before.
    Added(Notification),
    /// The notification of the same key, with its new fields.
    Updated(Notification),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListQuery {
    pub only_unread: bool,
    /// `None` for the first page; otherwise a `next_cursor` of an earlier page.
    pub cursor: Option<String>,
    /// Default 50, at most 200.
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Newest first, by `(created_ms, notification_id)`.
    pub items: Vec<Notification>,
    pub next_cursor: Option<String>,
    /// Every unread notification, whatever the query filtered out.
    pub unread_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadOutcome {
    /// Notifications that changed from unread to read, in the order handled.
    pub changed: Vec<Notification>,
    pub unread_count: u32,
}

#[derive(Debug)]
pub enum Error {
    Sqlite(windagent_db::rusqlite::Error),
    Json(serde_json::Error),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_cover_action_needed_error_and_done() {
        let all = Settings::default();
        for level in [
            Level::Info,
            Level::Success,
            Level::Warning,
            Level::Error,
            Level::ActionNeeded,
        ] {
            assert!(all.allows(level));
        }
        let none = Settings {
            needs_decision: false,
            failed: false,
            done: false,
        };
        assert!(none.allows(Level::Info));
        assert!(none.allows(Level::Warning));
        assert!(!none.allows(Level::ActionNeeded));
        assert!(!none.allows(Level::Error));
        assert!(!none.allows(Level::Success));
        assert_eq!(
            Level::parse(Level::ActionNeeded.as_str()),
            Some(Level::ActionNeeded)
        );
        assert_eq!(Level::parse("other"), None);
    }
}
