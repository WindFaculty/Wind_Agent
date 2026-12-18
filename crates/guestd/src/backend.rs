//! Giao diện phần hệ điều hành mà lõi dispatch gọi tới.
//!
//! Bản thật nằm ở `linux` (chỉ Linux); test dùng [`mock::FakeBackend`].

use std::sync::Arc;

use windagent_guestd_proto::{
    ExitInfo, HealthInfo, OpError, PtySize, Signal, SpawnRequest, Stream, SyncCopyRequest,
    SyncCopyResult,
};

/// Nhận output và kết thúc của exec do backend chạy.
pub trait ExecObserver: Send + Sync {
    /// Một khúc output (có thể rỗng - bỏ qua).
    fn output(&self, exec_id: &str, stream: Stream, bytes: &[u8]);
    /// Exec đã kết thúc; mọi `output` của exec này đã gọi xong trước đó.
    fn exited(&self, exec_id: &str, exit: ExitInfo);
}

/// Nhận thay đổi tệp từ cơ chế watch của backend.
pub trait WatchObserver: Send + Sync {
    fn paths_dirty(&self, watch_id: &str, paths: Vec<String>);
    fn overflow(&self, watch_id: &str);
}

pub trait Backend: Send + Sync {
    /// Sinh exec id duy nhất dạng `e-<số>-<6 hex>` (Linux).
    fn new_exec_id(&self) -> String;

    /// Khởi chạy tiến trình; trả pid. Output/exit đến qua `observer`.
    fn spawn(
        &self,
        exec_id: &str,
        request: &SpawnRequest,
        observer: Arc<dyn ExecObserver>,
    ) -> Result<u32, OpError>;

    fn write_stdin(&self, exec_id: &str, data: &[u8], close: bool) -> Result<(), OpError>;
    fn signal(&self, exec_id: &str, signal: Signal) -> Result<(), OpError>;
    fn resize(&self, exec_id: &str, size: PtySize) -> Result<(), OpError>;

    fn watch_start(
        &self,
        watch_id: &str,
        root: &str,
        exclude_dirs: &[String],
        observer: Arc<dyn WatchObserver>,
    ) -> Result<(), OpError>;
    fn watch_stop(&self, watch_id: &str) -> Result<(), OpError>;
    /// Chờ watch xử lý hết sự kiện đã nằm trong hàng đợi kernel trước lời gọi
    /// này (rào chắn cho `DrainChanges`: tệp ghi trước khi exec thoát phải có
    /// mặt trong tập dirty). Mặc định không làm gì.
    fn watch_flush(&self, _watch_id: &str) {}

    fn sync_copy(&self, request: &SyncCopyRequest) -> SyncCopyResult;

    fn health(&self, running_execs: u32) -> HealthInfo;
}

#[cfg(test)]
pub mod mock {
    //! Backend giả cho test trên mọi hệ điều hành (không đụng tiến trình/tệp thật).

    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use windagent_guestd_proto::{
        ErrorCode, ExitInfo, HealthInfo, OpError, PtySize, Signal, SpawnRequest, Stream,
        SyncCopyRequest, SyncCopyResult,
    };

    use super::{Backend, ExecObserver, WatchObserver};
    use crate::sync_copy::{CopyOutcome, SyncCopyFs};

    #[derive(Clone)]
    pub struct FakeSpawn {
        pub exec_id: String,
        pub request: SpawnRequest,
        pub observer: Arc<dyn ExecObserver>,
    }

    #[derive(Clone)]
    pub struct FakeWatch {
        pub watch_id: String,
        pub root: String,
        pub exclude_dirs: Vec<String>,
        pub observer: Arc<dyn WatchObserver>,
    }

    #[derive(Debug, Clone)]
    pub struct FakeStdinWrite {
        pub exec_id: String,
        pub data: Vec<u8>,
        pub close: bool,
    }

    #[derive(Debug, Clone)]
    pub struct FakeSignal {
        pub exec_id: String,
        pub signal: Signal,
    }

    #[derive(Debug, Clone)]
    pub struct FakeResize {
        pub exec_id: String,
        pub size: PtySize,
    }

    /// Ghi lại lời gọi; test tự bơm output/exit/watch/sync_copy.
    #[derive(Default)]
    pub struct FakeBackend {
        pub spawned: Mutex<Vec<FakeSpawn>>,
        pub stdin_writes: Mutex<Vec<FakeStdinWrite>>,
        pub signals: Mutex<Vec<FakeSignal>>,
        pub resizes: Mutex<Vec<FakeResize>>,
        pub watches: Mutex<HashMap<String, FakeWatch>>,
        pub stopped_watches: Mutex<Vec<String>>,
        pub sync_requests: Mutex<Vec<SyncCopyRequest>>,
        pub fail_next_spawn: Mutex<Option<OpError>>,
        pub next_pid: AtomicU64,
        pub next_exec_num: AtomicU64,
        pub health: Mutex<HealthInfo>,
    }

    impl FakeBackend {
        pub fn new() -> Self {
            Self {
                next_pid: AtomicU64::new(1000),
                next_exec_num: AtomicU64::new(1),
                health: Mutex::new(HealthInfo {
                    uptime_ms: 1234,
                    running_execs: 0,
                    mem_total_kib: 2048,
                    mem_available_kib: 1024,
                    load1_x100: 50,
                    online_cpus: 2,
                }),
                ..Self::default()
            }
        }

        pub fn emit_output(&self, exec_id: &str, stream: Stream, bytes: &[u8]) {
            let observer = self.observer(exec_id);
            if let Some(observer) = observer {
                observer.output(exec_id, stream, bytes);
            }
        }

        pub fn emit_exit(&self, exec_id: &str, exit: ExitInfo) {
            let observer = self.observer(exec_id);
            if let Some(observer) = observer {
                observer.exited(exec_id, exit);
            }
        }

        pub fn observer(&self, exec_id: &str) -> Option<Arc<dyn ExecObserver>> {
            self.spawned
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.exec_id == exec_id)
                .map(|s| s.observer.clone())
        }
    }

    struct FakeSyncFs;

    impl SyncCopyFs for FakeSyncFs {
        fn copy_path(
            &self,
            _src_root: &Path,
            _dst_root: &Path,
            _rel: &str,
        ) -> Result<CopyOutcome, String> {
            Ok(CopyOutcome::Copied)
        }

        fn delete_path(&self, _dst_root: &Path, _rel: &str) -> Result<(), String> {
            Ok(())
        }
    }

    impl Backend for FakeBackend {
        fn new_exec_id(&self) -> String {
            let n = self.next_exec_num.fetch_add(1, Ordering::SeqCst);
            format!("e-{n}-abc{n:03x}")
        }

        fn spawn(
            &self,
            exec_id: &str,
            request: &SpawnRequest,
            observer: Arc<dyn ExecObserver>,
        ) -> Result<u32, OpError> {
            if let Some(err) = self.fail_next_spawn.lock().unwrap().take() {
                return Err(err);
            }
            let pid = self.next_pid.fetch_add(1, Ordering::SeqCst) as u32;
            self.spawned.lock().unwrap().push(FakeSpawn {
                exec_id: exec_id.to_string(),
                request: request.clone(),
                observer,
            });
            Ok(pid)
        }

        fn write_stdin(&self, exec_id: &str, data: &[u8], close: bool) -> Result<(), OpError> {
            self.stdin_writes.lock().unwrap().push(FakeStdinWrite {
                exec_id: exec_id.to_string(),
                data: data.to_vec(),
                close,
            });
            Ok(())
        }

        fn signal(&self, exec_id: &str, signal: Signal) -> Result<(), OpError> {
            self.signals.lock().unwrap().push(FakeSignal {
                exec_id: exec_id.to_string(),
                signal,
            });
            Ok(())
        }

        fn resize(&self, exec_id: &str, size: PtySize) -> Result<(), OpError> {
            self.resizes.lock().unwrap().push(FakeResize {
                exec_id: exec_id.to_string(),
                size,
            });
            Ok(())
        }

        fn watch_start(
            &self,
            watch_id: &str,
            root: &str,
            exclude_dirs: &[String],
            observer: Arc<dyn WatchObserver>,
        ) -> Result<(), OpError> {
            self.watches.lock().unwrap().insert(
                watch_id.to_string(),
                FakeWatch {
                    watch_id: watch_id.to_string(),
                    root: root.to_string(),
                    exclude_dirs: exclude_dirs.to_vec(),
                    observer,
                },
            );
            Ok(())
        }

        fn watch_stop(&self, watch_id: &str) -> Result<(), OpError> {
            let removed = self.watches.lock().unwrap().remove(watch_id);
            if removed.is_none() {
                return Err(OpError {
                    code: ErrorCode::NotFound,
                    message: "không có watch".into(),
                });
            }
            self.stopped_watches
                .lock()
                .unwrap()
                .push(watch_id.to_string());
            Ok(())
        }

        fn sync_copy(&self, request: &SyncCopyRequest) -> SyncCopyResult {
            self.sync_requests.lock().unwrap().push(request.clone());
            crate::sync_copy::run_sync_copy(request, &FakeSyncFs)
        }

        fn health(&self, running_execs: u32) -> HealthInfo {
            let mut h = self.health.lock().unwrap().clone();
            h.running_execs = running_execs;
            h
        }
    }
}
