//! Trạng thái phiên GUI trong guest theo phiên VM (G6 agent-vm, P6):
//! khởi động dịch vụ nền `gui` (Xvfb + D-Bus + AT-SPI + openbox +
//! cua-driver), chờ dấu `@@gui-ready` hoặc `@@gui-error` trong nhật ký dịch
//! vụ, và giữ trạng thái `Off | Starting | Ready | Failed` cho UI/tính năng.
//!
//! Phần chạy nền dùng trait [`GuiSessionOps`] để test bằng bản giả
//! (start_service/service_log giả) không cần máy ảo thật.

use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use windagent_vm::gui_session::{
    GUI_ERROR_PREFIX, GUI_READY_LINE, GUI_SERVICE_NAME, gui_service_command,
};

/// Hạn chờ mặc định để phiên GUI in `@@gui-ready`.
pub const GUI_SESSION_WAIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Nhịp poll nhật ký dịch vụ GUI.
pub const GUI_SESSION_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Số byte cuối nhật ký dịch vụ GUI đọc mỗi lần poll.
pub const GUI_LOG_MAX_BYTES: u32 = 64 * 1024;

/// Trạng thái build template scratch GUI trong bộ nhớ host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuiTemplateState {
    Missing,
    Building { message: String },
    Ready,
    Failed { message: String },
}

/// Trạng thái template GUI trả cho handler `vm/gui_template`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiTemplateInfo {
    pub state: GuiTemplateState,
    pub version: Option<String>,
    pub path: Option<String>,
    pub size_bytes: Option<u64>,
    pub message: Option<String>,
}

/// Trạng thái phiên GUI của một phiên VM.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GuiSessionState {
    /// Chưa khởi động / không áp dụng (phiên không bật GUI hoặc VM chưa chạy).
    #[default]
    Off,
    /// Đã gửi yêu cầu chạy dịch vụ `gui`, đang chờ `@@gui-ready`.
    Starting,
    /// Xvfb, D-Bus, AT-SPI, openbox và cua-driver đã sẵn sàng.
    Ready,
    /// Khởi động lỗi hoặc quá hạn; `message` tiếng Việt để hiển thị.
    Failed { message: String },
}

/// Tham số poll nhật ký dịch vụ GUI (rút ngắn trong test).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuiPoll {
    pub timeout: Duration,
    pub interval: Duration,
}

impl Default for GuiPoll {
    fn default() -> Self {
        Self {
            timeout: GUI_SESSION_WAIT_TIMEOUT,
            interval: GUI_SESSION_POLL_INTERVAL,
        }
    }
}

/// Các thao tác dịch vụ nền trong guest mà phiên GUI cần; tách trait để test
/// bằng bản giả và để VmService định tuyến rảnh/exec.
pub trait GuiSessionOps: Send + Sync {
    fn service_running<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>>;
    fn start_service<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, Result<(), String>>;
    fn service_log<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        max_bytes: u32,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>>;
    /// Ghi script phiên GUI vào thư mục chia sẻ của phiên (lệnh dịch vụ nvx
    /// giới hạn 4096 byte nên dịch vụ chạy script từ tệp).
    fn install_script(&self, session_id: &str, width: u32, height: u32) -> Result<(), String>;
}

/// Phân tích nhật ký dịch vụ GUI: `@@gui-ready` → Ready; dòng
/// `@@gui-error <bước>: <chữ>` → Failed.
#[must_use]
pub fn parse_gui_log(log: &[u8]) -> Option<GuiSessionState> {
    let text = String::from_utf8_lossy(log);
    if text.lines().any(|line| line.trim() == GUI_READY_LINE) {
        return Some(GuiSessionState::Ready);
    }
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix(GUI_ERROR_PREFIX) {
            let message = rest.trim();
            return Some(GuiSessionState::Failed {
                message: if message.is_empty() {
                    "phiên GUI lỗi trong máy ảo".to_string()
                } else {
                    message.to_string()
                },
            });
        }
    }
    None
}

/// Đảm bảo dịch vụ `gui` chạy rồi poll nhật ký tới khi thấy `@@gui-ready`
/// hoặc `@@gui-error`. Nếu dịch vụ đã chạy thì không gọi `start_service` lại
/// (idempotent, vẫn đọc nhật ký để biết đã sẵn sàng hay chưa).
pub async fn run_gui_session(
    ops: &dyn GuiSessionOps,
    session_id: &str,
    width: u32,
    height: u32,
    poll: GuiPoll,
) -> GuiSessionState {
    let command = gui_service_command();
    drive_gui_session(ops, session_id, width, height, poll, &command, true).await
}

/// Như [`run_gui_session`] nhưng dùng nguyên văn script dịch vụ do host dựng
/// sẵn (phiên trong máy ảo dùng chung có màn hình X `:N` và thư mục riêng).
pub async fn run_gui_session_with_script(
    ops: &dyn GuiSessionOps,
    session_id: &str,
    width: u32,
    height: u32,
    poll: GuiPoll,
    script: &str,
) -> GuiSessionState {
    drive_gui_session(ops, session_id, width, height, poll, script, false).await
}

async fn drive_gui_session(
    ops: &dyn GuiSessionOps,
    session_id: &str,
    width: u32,
    height: u32,
    poll: GuiPoll,
    service_arg: &str,
    install_script: bool,
) -> GuiSessionState {
    let running = match ops.service_running(session_id, GUI_SERVICE_NAME).await {
        Ok(running) => running,
        Err(error) => {
            return GuiSessionState::Failed {
                message: format!("không kiểm tra được dịch vụ GUI: {error}"),
            };
        }
    };
    if !running {
        if install_script && let Err(error) = ops.install_script(session_id, width, height) {
            return GuiSessionState::Failed {
                message: format!("không ghi được script phiên GUI: {error}"),
            };
        }
        if let Err(error) = ops
            .start_service(session_id, GUI_SERVICE_NAME, service_arg)
            .await
        {
            return GuiSessionState::Failed {
                message: format!("không khởi động được dịch vụ GUI: {error}"),
            };
        }
    }
    let deadline = Instant::now() + poll.timeout;
    loop {
        let log = match ops
            .service_log(session_id, GUI_SERVICE_NAME, GUI_LOG_MAX_BYTES)
            .await
        {
            Ok(log) => log,
            Err(error) => {
                return GuiSessionState::Failed {
                    message: format!("không đọc được nhật ký phiên GUI: {error}"),
                };
            }
        };
        if let Some(state) = parse_gui_log(&log) {
            return state;
        }
        if Instant::now() >= deadline {
            return GuiSessionState::Failed {
                message: format!(
                    "quá hạn {} giây chờ phiên GUI sẵn sàng",
                    poll.timeout.as_secs()
                ),
            };
        }
        tokio::time::sleep(poll.interval).await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct FakeOps {
        running: bool,
        start_calls: AtomicUsize,
        started_script: Mutex<Option<String>>,
        logs: Mutex<VecDeque<Vec<u8>>>,
        start_error: Option<String>,
    }

    impl FakeOps {
        fn new(running: bool, logs: &[&str]) -> Self {
            Self {
                running,
                start_calls: AtomicUsize::new(0),
                started_script: Mutex::new(None),
                logs: Mutex::new(logs.iter().map(|log| log.as_bytes().to_vec()).collect()),
                start_error: None,
            }
        }
    }

    impl GuiSessionOps for FakeOps {
        fn service_running<'a>(
            &'a self,
            _session_id: &'a str,
            _name: &'a str,
        ) -> BoxFuture<'a, Result<bool, String>> {
            let running = self.running;
            Box::pin(async move { Ok(running) })
        }

        fn start_service<'a>(
            &'a self,
            _session_id: &'a str,
            _name: &'a str,
            script: &'a str,
        ) -> BoxFuture<'a, Result<(), String>> {
            self.start_calls.fetch_add(1, Ordering::SeqCst);
            *self.started_script.lock().expect("script") = Some(script.to_string());
            let result = match &self.start_error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            };
            Box::pin(async move { result })
        }

        fn service_log<'a>(
            &'a self,
            _session_id: &'a str,
            _name: &'a str,
            _max_bytes: u32,
        ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            let mut logs = self.logs.lock().expect("logs");
            let log = if logs.len() > 1 {
                logs.pop_front().unwrap_or_default()
            } else {
                logs.front().cloned().unwrap_or_default()
            };
            Box::pin(async move { Ok(log) })
        }

        fn install_script(
            &self,
            _session_id: &str,
            _width: u32,
            _height: u32,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    fn fast_poll() -> GuiPoll {
        GuiPoll {
            timeout: Duration::from_millis(80),
            interval: Duration::from_millis(5),
        }
    }

    #[tokio::test]
    async fn ready_khi_nhat_ky_co_moc_va_khoi_dong_mot_lan() {
        let ops = FakeOps::new(false, &["", "@@gui-ready\n"]);
        let state = run_gui_session(&ops, "s1", 1280, 720, fast_poll()).await;
        assert_eq!(state, GuiSessionState::Ready);
        assert_eq!(ops.start_calls.load(Ordering::SeqCst), 1);
        let script = ops
            .started_script
            .lock()
            .expect("script")
            .clone()
            .unwrap_or_default();
        assert_eq!(script, gui_service_command());
    }

    #[tokio::test]
    async fn error_trong_nhat_ky_di_vao_trang_thai_failed_tieng_viet() {
        let ops = FakeOps::new(false, &["@@gui-error Xvfb: không khởi động được\n"]);
        let state = run_gui_session(&ops, "s1", 1280, 720, fast_poll()).await;
        match state {
            GuiSessionState::Failed { message } => {
                assert!(message.contains("Xvfb: không khởi động được"), "{message}");
            }
            other => panic!("mong đợi Failed, nhận {other:?}"),
        }
        assert_eq!(ops.start_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn qua_han_cho_gui_ready_thi_bao_loi() {
        let ops = FakeOps::new(false, &[""]);
        let state = run_gui_session(
            &ops,
            "s1",
            1280,
            720,
            GuiPoll {
                timeout: Duration::from_millis(30),
                interval: Duration::from_millis(5),
            },
        )
        .await;
        match state {
            GuiSessionState::Failed { message } => {
                assert!(message.contains("quá hạn"), "{message}");
            }
            other => panic!("mong đợi Failed do quá hạn, nhận {other:?}"),
        }
    }

    #[tokio::test]
    async fn dich_vu_da_chay_thi_khong_start_lai_ma_van_doc_nhat_ky() {
        let ops = FakeOps::new(true, &["@@gui-ready\n"]);
        let state = run_gui_session(&ops, "s1", 1280, 720, fast_poll()).await;
        assert_eq!(state, GuiSessionState::Ready);
        assert_eq!(
            ops.start_calls.load(Ordering::SeqCst),
            0,
            "dịch vụ gui đã chạy thì giữ, không start lại"
        );
    }

    #[tokio::test]
    async fn script_truyen_thang_khong_goi_install_script_khi_dung_script_rieng() {
        let ops = FakeOps::new(false, &["@@gui-ready\n"]);
        let script = "set -u\nexport DISPLAY=:7\n";
        let state = run_gui_session_with_script(&ops, "s1", 1280, 720, fast_poll(), script).await;
        assert_eq!(state, GuiSessionState::Ready);
        assert_eq!(ops.start_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            ops.started_script
                .lock()
                .expect("script")
                .clone()
                .unwrap_or_default(),
            script
        );
    }

    #[test]
    fn parse_gui_log_nhan_ready_va_error() {
        assert_eq!(
            parse_gui_log("log trước\n@@gui-ready\n".as_bytes()),
            Some(GuiSessionState::Ready)
        );
        assert_eq!(
            parse_gui_log("@@gui-error D-Bus: không mở được bus\n".as_bytes()),
            Some(GuiSessionState::Failed {
                message: "D-Bus: không mở được bus".to_string()
            })
        );
        assert_eq!(parse_gui_log("chưa có gì\n".as_bytes()), None);
    }
}
