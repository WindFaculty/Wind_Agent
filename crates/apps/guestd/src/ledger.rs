//! Bảng exec trong guest: exec đang chạy + tối đa [`FINISHED_EXECS_KEPT`]
//! exec đã kết thúc (cũ nhất bị quên trước), idempotency theo `request_id`
//! và giới hạn [`MAX_RUNNING_EXECS`].

use std::collections::{HashMap, VecDeque};

use windagent_guestd_proto::{
    ErrorCode, ExecRecord, ExecState, ExitInfo, FINISHED_EXECS_KEPT, MAX_RUNNING_EXECS, OpError,
    Stream,
};

use crate::ring::RingBuffer;

#[derive(Debug)]
pub struct ExecEntry {
    pub record: ExecRecord,
    pub stdout: RingBuffer,
    pub stderr: RingBuffer,
}

impl ExecEntry {
    pub fn new(record: ExecRecord) -> Self {
        Self {
            record,
            stdout: RingBuffer::new(),
            stderr: RingBuffer::new(),
        }
    }

    /// Ghi output vào ring của luồng tương ứng; cập nhật tổng độ dài.
    pub fn append_output(&mut self, stream: Stream, bytes: &[u8]) -> u64 {
        let start = match stream {
            Stream::Stdout => self.stdout.write(bytes),
            Stream::Stderr => self.stderr.write(bytes),
        };
        self.record.stdout_len = self.stdout.total_len();
        self.record.stderr_len = self.stderr.total_len();
        start
    }
}

#[derive(Debug, Default)]
pub struct Ledger {
    entries: HashMap<String, ExecEntry>,
    by_request: HashMap<String, String>,
    /// Thứ tự chèn để `ListExecs` ổn định.
    order: Vec<String>,
    /// Thứ tự kết thúc để quên exec cũ nhất.
    finished_order: VecDeque<String>,
    running: usize,
}

pub fn op_error(code: ErrorCode, message: impl Into<String>) -> OpError {
    OpError {
        code,
        message: message.into(),
    }
}

impl Ledger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn running_count(&self) -> u32 {
        self.running as u32
    }

    pub fn get(&self, exec_id: &str) -> Option<&ExecEntry> {
        self.entries.get(exec_id)
    }

    pub fn get_mut(&mut self, exec_id: &str) -> Option<&mut ExecEntry> {
        self.entries.get_mut(exec_id)
    }

    /// Tìm exec cũ theo `request_id` (idempotency của `Spawn`).
    pub fn find_by_request(&self, request_id: &str) -> Option<&ExecEntry> {
        let id = self.by_request.get(request_id)?;
        self.entries.get(id)
    }

    /// Kiểm tra trước khi spawn: trả exec cũ nếu đã có `request_id`; nếu
    /// chưa có và đã đủ [`MAX_RUNNING_EXECS`] thì `Busy`.
    pub fn check_spawn(&self, request_id: &str) -> Result<Option<ExecRecord>, OpError> {
        if let Some(entry) = self.find_by_request(request_id) {
            return Ok(Some(entry.record.clone()));
        }
        if self.running >= MAX_RUNNING_EXECS {
            return Err(op_error(
                ErrorCode::Busy,
                format!("đã có tối đa {MAX_RUNNING_EXECS} exec đang chạy"),
            ));
        }
        Ok(None)
    }

    /// Chèn exec mới đang chạy; vẫn kiểm giới hạn và idempotency.
    pub fn insert_running(&mut self, entry: ExecEntry) -> Result<Option<ExecRecord>, OpError> {
        let request_id = entry.record.request_id.clone();
        let exec_id = entry.record.exec_id.clone();
        if let Some(existing) = self.find_by_request(&request_id) {
            return Ok(Some(existing.record.clone()));
        }
        if self.running >= MAX_RUNNING_EXECS {
            return Err(op_error(
                ErrorCode::Busy,
                format!("đã có tối đa {MAX_RUNNING_EXECS} exec đang chạy"),
            ));
        }
        self.by_request.insert(request_id, exec_id.clone());
        self.order.push(exec_id.clone());
        self.entries.insert(exec_id, entry);
        self.running += 1;
        Ok(None)
    }

    /// Gỡ exec vừa chèn nhưng spawn thất bại (coi như chưa từng có).
    pub fn remove_unstarted(&mut self, exec_id: &str) {
        if let Some(entry) = self.entries.remove(exec_id) {
            if matches!(entry.record.state, ExecState::Running) {
                self.running = self.running.saturating_sub(1);
            }
            self.by_request.remove(&entry.record.request_id);
            self.order.retain(|id| id != exec_id);
        }
    }

    pub fn set_pid(&mut self, exec_id: &str, pid: u32) {
        if let Some(entry) = self.entries.get_mut(exec_id) {
            entry.record.pid = pid;
        }
    }

    pub fn set_stdin_open(&mut self, exec_id: &str, open: bool) {
        if let Some(entry) = self.entries.get_mut(exec_id) {
            entry.record.stdin_open = open;
        }
    }

    /// Đánh dấu exec đã kết thúc, giảm số đang chạy và quên exec đã kết
    /// thúc cũ nhất nếu vượt [`FINISHED_EXECS_KEPT`]. Trả về các `exec_id`
    /// đã bị quên để dọn attachment.
    pub fn mark_exited(&mut self, exec_id: &str, exit: ExitInfo) -> Vec<String> {
        let was_running = match self.entries.get_mut(exec_id) {
            Some(entry) => {
                let was = matches!(entry.record.state, ExecState::Running);
                entry.record.state = ExecState::Exited(exit);
                entry.record.stdin_open = false;
                was
            }
            None => return Vec::new(),
        };
        if !was_running {
            return Vec::new();
        }
        self.running = self.running.saturating_sub(1);
        self.finished_order.push_back(exec_id.to_string());
        let mut evicted = Vec::new();
        while self.finished_order.len() > FINISHED_EXECS_KEPT {
            let Some(old_id) = self.finished_order.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&old_id) {
                if matches!(entry.record.state, ExecState::Exited(_)) {
                    self.by_request.remove(&entry.record.request_id);
                    self.order.retain(|id| id != &old_id);
                    evicted.push(old_id);
                } else {
                    // Không xảy ra nếu bất biến giữ, nhưng đừng mất exec đang chạy.
                    self.by_request
                        .insert(entry.record.request_id.clone(), old_id.clone());
                    self.entries.insert(old_id, entry);
                }
            }
        }
        evicted
    }

    /// Bỏ exec đã kết thúc khỏi ledger.
    pub fn forget(&mut self, exec_id: &str) -> Result<(), OpError> {
        let Some(entry) = self.entries.get(exec_id) else {
            return Err(op_error(
                ErrorCode::NotFound,
                format!("không có exec '{exec_id}'"),
            ));
        };
        if matches!(entry.record.state, ExecState::Running) {
            return Err(op_error(
                ErrorCode::InvalidArgument,
                format!("exec '{exec_id}' đang chạy, không thể quên"),
            ));
        }
        if let Some(entry) = self.entries.remove(exec_id) {
            self.by_request.remove(&entry.record.request_id);
        }
        self.order.retain(|id| id != exec_id);
        self.finished_order.retain(|id| id != exec_id);
        Ok(())
    }

    pub fn list(&self) -> Vec<ExecRecord> {
        self.order
            .iter()
            .filter_map(|id| self.entries.get(id).map(|e| e.record.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_guestd_proto::ExitInfo;

    fn record(exec_id: &str, request_id: &str) -> ExecRecord {
        ExecRecord {
            exec_id: exec_id.into(),
            request_id: request_id.into(),
            tag: None,
            pid: 42,
            command: "echo hi".into(),
            cwd: "/tmp".into(),
            started_ms: 0,
            state: ExecState::Running,
            stdout_len: 0,
            stderr_len: 0,
            pty: false,
            stdin_open: false,
        }
    }

    fn exit(code: i32) -> ExitInfo {
        ExitInfo {
            code: Some(code),
            signal: None,
            duration_ms: 1,
            timed_out: false,
        }
    }

    #[test]
    fn idempotency_theo_request_id() {
        let mut l = Ledger::new();
        assert!(l.check_spawn("r1").unwrap().is_none());
        let inserted = l
            .insert_running(ExecEntry::new(record("e1", "r1")))
            .unwrap();
        assert!(inserted.is_none());
        // Gửi lại cùng request_id trả exec cũ.
        let old = l.check_spawn("r1").unwrap().expect("exec cũ");
        assert_eq!(old.exec_id, "e1");
        let dup = l
            .insert_running(ExecEntry::new(record("e2", "r1")))
            .unwrap()
            .expect("không chèn mới");
        assert_eq!(dup.exec_id, "e1");
        assert_eq!(l.list().len(), 1);
        assert_eq!(l.running_count(), 1);
    }

    #[test]
    fn gioi_han_running_busy() {
        let mut l = Ledger::new();
        for i in 0..MAX_RUNNING_EXECS {
            l.insert_running(ExecEntry::new(record(&format!("e{i}"), &format!("r{i}"))))
                .unwrap();
        }
        let err = l.check_spawn("r-moi").unwrap_err();
        assert_eq!(err.code, ErrorCode::Busy);
        let err = l
            .insert_running(ExecEntry::new(record("e-qua", "r-qua")))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Busy);
        // Kết thúc một exec thì có chỗ.
        l.mark_exited("e0", exit(0));
        assert!(l.check_spawn("r-moi").unwrap().is_none());
        assert_eq!(l.running_count(), (MAX_RUNNING_EXECS - 1) as u32);
    }

    #[test]
    fn quen_exec_cu_nhat_khi_vuot_giu_lai() {
        let mut l = Ledger::new();
        for i in 0..=FINISHED_EXECS_KEPT {
            let id = format!("e{i}");
            l.insert_running(ExecEntry::new(record(&id, &format!("r{i}"))))
                .unwrap();
            l.mark_exited(&id, exit(0));
        }
        assert_eq!(l.list().len(), FINISHED_EXECS_KEPT);
        assert!(l.get("e0").is_none());
        assert!(l.find_by_request("r0").is_none());
        assert!(l.get(&format!("e{FINISHED_EXECS_KEPT}")).is_some());
    }

    #[test]
    fn forget_chi_exec_da_ket_thuc() {
        let mut l = Ledger::new();
        l.insert_running(ExecEntry::new(record("e1", "r1")))
            .unwrap();
        assert_eq!(l.forget("e1").unwrap_err().code, ErrorCode::InvalidArgument);
        l.mark_exited("e1", exit(3));
        l.forget("e1").unwrap();
        assert_eq!(l.forget("e1").unwrap_err().code, ErrorCode::NotFound);
        assert!(l.list().is_empty());
        // Request id đã quên có thể spawn lại.
        assert!(l.check_spawn("r1").unwrap().is_none());
    }

    #[test]
    fn output_va_do_dai_luu_trong_record() {
        let mut l = Ledger::new();
        l.insert_running(ExecEntry::new(record("e1", "r1")))
            .unwrap();
        let e = l.get_mut("e1").unwrap();
        assert_eq!(e.append_output(Stream::Stdout, b"hello"), 0);
        assert_eq!(e.append_output(Stream::Stderr, b"err"), 0);
        assert_eq!(e.append_output(Stream::Stdout, b"!"), 5);
        assert_eq!(e.record.stdout_len, 6);
        assert_eq!(e.record.stderr_len, 3);
        assert_eq!(e.stdout.read_from(0).1, b"hello!");
    }
}
