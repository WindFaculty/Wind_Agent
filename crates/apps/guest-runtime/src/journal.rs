//! Nhật ký sự kiện bền vững cho `windagent-guest-runtime` (ADR-G7-005).
//!
//! Mọi sự kiện `session/update` và `workspace/update` được gán `seq` đơn điệu
//! và ghi vào `<root>/journal/rpc_events.jsonl` **trước** khi đẩy ra stdout để
//! `events/since` có thể phát bù đầy đủ khi host gắn lại sau sự cố.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windagent_agent_api::guest::{
    GuestJournalEvent, GuestSessionUpdateNotification, GuestWorkspaceUpdateNotification,
};
use windagent_session_api::SessionUpdateNotification;
use windagent_types::{SafeU64, SessionId, WorkspaceId};
use windagent_workspace_api::{WorkspaceUpdate, WorkspaceUpdateNotification};

const RPC_EVENTS_FILE: &str = "rpc_events.jsonl";

struct JournalState {
    file: File,
    seq_head: u64,
}

/// Nhật ký JSONL an toàn đồng thời cho một phiên trong guest.
pub struct EventJournal {
    dir: PathBuf,
    rpc_log_path: PathBuf,
    state: Mutex<JournalState>,
}

impl EventJournal {
    /// Mở (hoặc tạo mới) thư mục journal `<root>/journal` và đọc lại `seq_head`
    /// từ các bản ghi hợp lệ hiện có.
    pub fn open(dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let rpc_log_path = dir.join(RPC_EVENTS_FILE);
        let seq_head = scan_seq_head(&rpc_log_path)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&rpc_log_path)?;
        Ok(Self {
            dir,
            rpc_log_path,
            state: Mutex::new(JournalState { file, seq_head }),
        })
    }

    /// Đường dẫn tệp event log của `windagent_agent::session::Session` (`<dir>/<sid>.jsonl`).
    #[must_use]
    pub fn session_log_path(&self, session_id: &SessionId) -> PathBuf {
        self.dir.join(format!("{}.jsonl", session_id.as_str()))
    }

    /// Số thứ tự mới nhất đã ghi vào journal.
    #[must_use]
    pub fn seq_head(&self) -> u64 {
        self.state
            .lock()
            .map(|guard| guard.seq_head)
            .unwrap_or_default()
    }

    /// Ghi một `SessionUpdateNotification` vào journal trước khi phát ra stdout.
    ///
    /// Giữ `seq` của event log phiên nếu nó lớn hơn `seq_head`, ngược lại tăng
    /// `seq_head + 1` để bảo đảm dãy `seq` luôn tăng nghiêm ngặt kể cả khi xen
    /// kẽ với `workspace/update` hoặc sau khi resume.
    pub fn record_session_update(
        &self,
        notification: SessionUpdateNotification,
    ) -> std::io::Result<GuestSessionUpdateNotification> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.seq_head.saturating_add(1).max(notification.seq.get());
        let wrapped = GuestSessionUpdateNotification {
            seq: SafeU64::saturating(next),
            notification,
        };
        let record = GuestJournalEvent::SessionUpdate(wrapped.clone());
        append_record(&mut guard.file, &record)?;
        guard.seq_head = next;
        Ok(wrapped)
    }

    /// Ghi một `WorkspaceUpdate` vào journal trước khi phát ra stdout.
    pub fn record_workspace_update(
        &self,
        workspace_id: WorkspaceId,
        update: WorkspaceUpdate,
    ) -> std::io::Result<GuestWorkspaceUpdateNotification> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = guard.seq_head.saturating_add(1);
        let seq = SafeU64::saturating(next);
        let wrapped = GuestWorkspaceUpdateNotification {
            seq,
            notification: WorkspaceUpdateNotification {
                workspace_id,
                seq,
                update,
            },
        };
        let record = GuestJournalEvent::WorkspaceUpdate(wrapped.clone());
        append_record(&mut guard.file, &record)?;
        guard.seq_head = next;
        Ok(wrapped)
    }

    /// Trả về `(seq_head, events)` cho mọi bản ghi có `seq > after_seq`.
    pub fn events_since(&self, after_seq: u64) -> std::io::Result<(u64, Vec<GuestJournalEvent>)> {
        let seq_head = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.file.flush()?;
            guard.seq_head
        };
        let events = read_events_since(&self.rpc_log_path, after_seq)?;
        Ok((seq_head, events))
    }
}

fn append_record(file: &mut File, record: &GuestJournalEvent) -> std::io::Result<()> {
    let mut line = serde_json::to_string(record)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    line.push('\n');
    file.write_all(line.as_bytes())?;
    file.flush()
}

fn scan_seq_head(path: &Path) -> std::io::Result<u64> {
    if !path.exists() {
        return Ok(0);
    }
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut head = 0u64;
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(event) = serde_json::from_str::<GuestJournalEvent>(trimmed) {
            head = head.max(event.seq());
        }
    }
    Ok(head)
}

fn read_events_since(path: &Path, after_seq: u64) -> std::io::Result<Vec<GuestJournalEvent>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut events = Vec::new();
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<GuestJournalEvent>(trimmed) {
            Ok(event) if event.seq() > after_seq => events.push(event),
            Ok(_) => {}
            Err(_) => {
                // Bỏ qua dòng dở cuối tệp nếu tiến trình trước bị ngắt đột ngột.
            }
        }
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_session_api::{SessionUpdate, TurnState};
    use windagent_types::TurnId;

    #[test]
    fn journal_records_monotonic_seq_and_replays_after_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let journal = EventJournal::open(dir.path()).expect("open");
        assert_eq!(journal.seq_head(), 0);

        let first = journal
            .record_session_update(SessionUpdateNotification {
                session_id: SessionId::from("s1"),
                seq: SafeU64::new(1),
                update: SessionUpdate::TurnCompleted {
                    turn_id: TurnId::from("t1"),
                    state: TurnState::Completed,
                    stop_reason: "end_turn".into(),
                    error: None,
                },
            })
            .expect("record 1");
        assert_eq!(first.seq.get(), 1);

        let ws = journal
            .record_workspace_update(
                WorkspaceId::from("w1"),
                WorkspaceUpdate::ExternalChangeDetected {
                    paths: vec!["a.txt".into()],
                },
            )
            .expect("record 2");
        assert_eq!(ws.seq.get(), 2);

        // Nếu session phát seq <= seq_head, journal vẫn bảo đảm tăng nghiêm ngặt.
        let third = journal
            .record_session_update(SessionUpdateNotification {
                session_id: SessionId::from("s1"),
                seq: SafeU64::new(2),
                update: SessionUpdate::TurnCompleted {
                    turn_id: TurnId::from("t2"),
                    state: TurnState::Completed,
                    stop_reason: "end_turn".into(),
                    error: None,
                },
            })
            .expect("record 3");
        assert_eq!(third.seq.get(), 3);

        let reopened = EventJournal::open(dir.path()).expect("reopen");
        assert_eq!(reopened.seq_head(), 3);
        let (head, all) = reopened.events_since(0).expect("events_since(0)");
        assert_eq!(head, 3);
        assert_eq!(all.len(), 3);
        let (_, tail) = reopened.events_since(1).expect("events_since(1)");
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].seq(), 2);
        assert_eq!(tail[1].seq(), 3);
    }
}
