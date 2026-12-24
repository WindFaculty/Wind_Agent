//! File watcher per workspace (DES-G3-040).
//!
//! `notify` is debounced by 200 ms and emits
//! [`WorkspaceEvent::FilesChanged`] with source [`EventSource::External`].
//! `.git/`, `.windagent/` and our own `*.wa-tmp-*` temps are ignored. Writes
//! made by a commit are reported by the commit path with the ChangeSet source;
//! watcher echoes of those writes are suppressed for 2 s by `(path, post_hash)`.
//!
//! [`WorkspaceEvent::RescanNeeded`] reports the losses `notify` tells us about.
//! It does not report all of them: notify 8.2 ignores a `ReadDirectoryChangesW`
//! overflow, so a consumer that must be exact also has to re-check the disk.

use std::fs;
use std::path::Path;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use windagent_workspace_api::ChangeSource;

use crate::error::WorkspaceError;
use crate::paths::path_string;
use crate::registry::Workspace;
use crate::util::sha256_hex;

/// Debounce window for file system events.
pub const DEBOUNCE: Duration = Duration::from_millis(200);
/// How long a commit's writes are protected from watcher echoes.
pub const WRITE_ECHO_WINDOW: Duration = Duration::from_secs(2);

/// Where a file change came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSource {
    Agent,
    Subagent,
    ExternalAgent,
    User,
    Revert,
    External,
}

impl From<ChangeSource> for EventSource {
    fn from(source: ChangeSource) -> Self {
        match source {
            ChangeSource::Agent => Self::Agent,
            ChangeSource::Subagent => Self::Subagent,
            ChangeSource::ExternalAgent => Self::ExternalAgent,
            ChangeSource::User => Self::User,
            ChangeSource::Revert => Self::Revert,
        }
    }
}

/// Events emitted on a workspace channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceEvent {
    FilesChanged {
        paths: Vec<String>,
        source: EventSource,
    },
    /// Changes may have been lost; anything derived from files must be
    /// re-checked against disk.
    RescanNeeded,
}

/// A write made by our own commit, used to suppress the watcher echo.
pub(crate) struct OwnWrite {
    pub path: String,
    pub post_hash: Option<String>,
    pub at: Instant,
}

pub(crate) struct WatcherHandle {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

/// Starts the watcher for `workspace`. Idempotent.
pub(crate) fn start(workspace: &Arc<Workspace>) -> Result<(), WorkspaceError> {
    let mut slot: MutexGuard<'_, Option<WatcherHandle>> = workspace.watcher_slot();
    if slot.is_some() {
        return Ok(());
    }
    let weak = Arc::downgrade(workspace);
    let root = workspace.root().to_path_buf();
    let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
        let Some(workspace) = weak.upgrade() else {
            return;
        };
        let Ok(events) = result else {
            workspace.emit(WorkspaceEvent::RescanNeeded);
            return;
        };
        if events.iter().any(|event| loses_changes(&event.event)) {
            workspace.emit(WorkspaceEvent::RescanNeeded);
        }
        let mut paths = Vec::new();
        for event in events {
            if matches!(event.event.kind, EventKind::Access(_)) {
                continue;
            }
            for path in &event.event.paths {
                let Some(relative) = workspace.relative_of(path) else {
                    continue;
                };
                let display = path_string(&relative);
                if display.is_empty() || is_internal_path(&display) {
                    continue;
                }
                if workspace.is_own_write(&display) {
                    continue;
                }
                paths.push(display);
            }
        }
        paths.sort();
        paths.dedup();
        if !paths.is_empty() {
            workspace.emit(WorkspaceEvent::FilesChanged {
                paths,
                source: EventSource::External,
            });
        }
    })
    .map_err(|error| WorkspaceError::Internal(format!("watcher: {error}")))?;
    debouncer
        .watch(&root, RecursiveMode::Recursive)
        .map_err(|error| WorkspaceError::Internal(format!("watcher: {error}")))?;
    *slot = Some(WatcherHandle {
        _debouncer: debouncer,
    });
    Ok(())
}

/// A rescan request, or a change that does not say what changed.
fn loses_changes(event: &notify::Event) -> bool {
    event.need_rescan() || (event.paths.is_empty() && !matches!(event.kind, EventKind::Access(_)))
}

fn is_internal_path(display: &str) -> bool {
    display.contains(".wa-tmp-")
        || display.strip_prefix(".git/").is_some()
        || display == ".git"
        || display.strip_prefix(".windagent/").is_some()
        || display == ".windagent"
}

impl Workspace {
    /// True when `display` (relative) is an echo of a write from our own
    /// commit within the last two seconds and the file still has the recorded
    /// post-image hash.
    fn is_own_write(&self, display: &str) -> bool {
        let now = Instant::now();
        let mut writes = self.own_writes();
        writes.retain(|_, write| now.duration_since(write.at) < WRITE_ECHO_WINDOW);
        let Some(write) = writes.get(&display.to_lowercase()) else {
            return false;
        };
        let absolute = self.root().join(Path::new(&write.path));
        match &write.post_hash {
            Some(hash) => fs::read(&absolute)
                .map(|bytes| sha256_hex(&bytes) == *hash)
                .unwrap_or(false),
            None => !absolute.exists(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_paths_are_filtered() {
        assert!(is_internal_path(".git"));
        assert!(is_internal_path(".git/objects/x"));
        assert!(is_internal_path(".windagent/session.jsonl"));
        assert!(is_internal_path("src/.a.wa-tmp-1"));
        assert!(!is_internal_path("src/main.rs"));
        assert!(!is_internal_path(".gitignore"));
    }

    #[test]
    fn rescan_requests_and_pathless_changes_count_as_lost() {
        use notify::event::{AccessKind, Event, Flag};

        assert!(loses_changes(
            &Event::new(EventKind::Other).set_flag(Flag::Rescan)
        ));
        assert!(loses_changes(&Event::new(EventKind::Any)));
        assert!(!loses_changes(&Event::new(EventKind::Access(
            AccessKind::Any
        ))));
        assert!(!loses_changes(
            &Event::new(EventKind::Any).add_path("a.rs".into())
        ));
    }

    #[test]
    fn change_sources_map_to_event_sources() {
        assert_eq!(EventSource::from(ChangeSource::Agent), EventSource::Agent);
        assert_eq!(EventSource::from(ChangeSource::Revert), EventSource::Revert);
    }
}
