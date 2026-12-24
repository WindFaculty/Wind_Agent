use super::*;

/// Hạn chờ khoá VM/exec cho thao tác dịch vụ khởi động phiên GUI (chạy nền,
/// có thể phải đợi exec đầu tiên của agent đăng ký xong).
pub(super) const GUI_SERVICE_LOCK_WAIT: Duration = Duration::from_secs(120);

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

/// Tác vụ tải tarball cua-driver + build template GUI; tách trait để test
/// chuyển trạng thái và chống build đồng thời bằng bản giả.
pub trait GuiTemplateOps: Send + Sync {
    fn download<'a>(&'a self, root: &'a VmRoot) -> BoxFuture<'a, Result<PathBuf, String>>;
    fn build(
        &self,
        manager: &VmManager,
        tarball: &Path,
        progress: &dyn Fn(&str),
    ) -> Result<GuiTemplateManifest, String>;
}

pub(super) struct RealGuiTemplateOps;

impl GuiTemplateOps for RealGuiTemplateOps {
    fn download<'a>(&'a self, root: &'a VmRoot) -> BoxFuture<'a, Result<PathBuf, String>> {
        Box::pin(download_cua_driver(root))
    }

    fn build(
        &self,
        manager: &VmManager,
        tarball: &Path,
        progress: &dyn Fn(&str),
    ) -> Result<GuiTemplateManifest, String> {
        build_template(manager, tarball, progress).map_err(|error| error.to_string())
    }
}

/// Ghi tệp tải về qua tệp tạm rồi rename; SHA256 sai thì xóa và báo lỗi.
/// Tách khỏi phần mạng để test được kiểm hash và dọn tệp tạm.
pub(crate) fn store_download(
    dir: &Path,
    asset: &str,
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("không tạo được thư mục tải về {}: {error}", dir.display()))?;
    let path = dir.join(asset);
    let tmp = dir.join(format!("{asset}.tmp"));
    std::fs::write(&tmp, bytes)
        .map_err(|error| format!("không ghi được tệp tạm {}: {error}", tmp.display()))?;
    let actual = sha256_hex(bytes);
    if actual != expected_sha256 {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&path);
        return Err(format!(
            "SHA256 của {asset} không khớp: mong đợi {expected_sha256}, nhận {actual}; đã xóa tệp tải về"
        ));
    }
    std::fs::rename(&tmp, &path)
        .map_err(|error| format!("không đặt được tệp {}: {error}", path.display()))?;
    Ok(path)
}

/// Tải `cua-driver` về `<data_root>/downloads/<asset>` (không proxy/không
/// credential). Đã có tệp đúng hash thì bỏ qua tải lại.
pub(super) async fn download_cua_driver(root: &VmRoot) -> Result<PathBuf, String> {
    let dir = root.data_root.join("downloads");
    let path = dir.join(CUA_DRIVER_ASSET);
    if file_matches_sha256(&path, CUA_DRIVER_SHA256) {
        return Ok(path);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(300))
        .user_agent("windagent")
        .build()
        .map_err(|error| format!("không tạo được client tải cua-driver: {error}"))?;
    let response = client
        .get(CUA_DRIVER_URL)
        .send()
        .await
        .map_err(|error| format!("tải cua-driver thất bại: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "tải cua-driver thất bại: HTTP {}",
            response.status()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("đọc dữ liệu cua-driver thất bại: {error}"))?;
    store_download(&dir, CUA_DRIVER_ASSET, &bytes, CUA_DRIVER_SHA256)
}

/// Cầu nối dịch vụ nền của VmService cho phiên GUI (định tuyến rảnh/exec).
pub(super) struct ServiceGuiOps {
    service: Arc<VmService>,
}

impl GuiSessionOps for ServiceGuiOps {
    fn service_running<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.service
                .service_running_waiting(session_id, name, GUI_SERVICE_LOCK_WAIT)
                .await
                .map_err(|error| error.message)
        })
    }

    fn start_service<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.service
                .start_service(session_id, name, script)
                .await
                .map_err(|error| error.message)
        })
    }

    fn service_log<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        max_bytes: u32,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let reply = self
                .service
                .apply_service_waiting(
                    session_id,
                    ServiceRequest::Log {
                        name: name.to_string(),
                        max_bytes,
                    },
                    GUI_SERVICE_LOCK_WAIT,
                )
                .await
                .map_err(|error| error.message)?;
            match reply {
                ServiceReply::Log(bytes) => Ok(bytes),
                _ => Err("guest trả lời nhật ký dịch vụ không hợp lệ".to_string()),
            }
        })
    }

    fn install_script(&self, session_id: &str, width: u32, height: u32) -> Result<(), String> {
        let paths = self
            .service
            .manager
            .paths(session_id)
            .map_err(|error| error.to_string())?;
        windagent_vm::gui_session::install_gui_script(&paths.work_dir(), width, height)
            .map_err(|error| error.to_string())
    }
}

impl VmService {
    /// Trạng thái/ kích hoạt build template GUI. `build = true` chạy tác vụ
    /// nền và trả ngay trạng thái đang build (không chặn handler); đang build
    /// hoặc đã sẵn sàng thì không khởi động thêm.
    pub async fn gui_template(self: &Arc<Self>, build: bool) -> GuiTemplateInfo {
        let root = self.manager.root().clone();
        {
            let mut state = self
                .gui_template_state
                .lock()
                .expect("gui_template_state poisoned");
            if matches!(*state, GuiTemplateState::Missing) && template_ready(&root) {
                *state = GuiTemplateState::Ready;
            }
        }
        if build {
            let mut state = self
                .gui_template_state
                .lock()
                .expect("gui_template_state poisoned");
            if matches!(
                *state,
                GuiTemplateState::Missing | GuiTemplateState::Failed { .. }
            ) {
                *state = GuiTemplateState::Building {
                    message: "đang chuẩn bị tải cua-driver…".to_string(),
                };
                drop(state);
                self.spawn_gui_template_build();
            }
        }
        self.gui_template_info(&root)
    }

    pub(super) fn gui_template_info(&self, root: &VmRoot) -> GuiTemplateInfo {
        let state = self
            .gui_template_state
            .lock()
            .expect("gui_template_state poisoned")
            .clone();
        let (version, path, size_bytes, message) = match &state {
            GuiTemplateState::Missing => (None, None, None, None),
            GuiTemplateState::Building { message } | GuiTemplateState::Failed { message } => {
                (None, None, None, Some(message.clone()))
            }
            GuiTemplateState::Ready => {
                let manifest = read_manifest(root);
                let path = template_path(root);
                let size_bytes = manifest
                    .as_ref()
                    .map(|m| m.size_bytes)
                    .or_else(|| std::fs::metadata(&path).ok().map(|meta| meta.len()));
                let version = manifest
                    .map(|m| m.version)
                    .unwrap_or_else(|| TEMPLATE_VERSION.to_string());
                (
                    Some(version),
                    Some(path.display().to_string()),
                    size_bytes,
                    None,
                )
            }
        };
        GuiTemplateInfo {
            state,
            version,
            path,
            size_bytes,
            message,
        }
    }

    pub(super) fn spawn_gui_template_build(self: &Arc<Self>) {
        let manager = Arc::clone(&self.manager);
        let ops = Arc::clone(&self.gui_template_ops);
        let state = Arc::clone(&self.gui_template_state);
        tokio::spawn(async move {
            let root = manager.root().clone();
            let result: Result<(), String> = async {
                let tarball = ops.download(&root).await?;
                {
                    let mut guard = state.lock().expect("gui_template_state poisoned");
                    *guard = GuiTemplateState::Building {
                        message: "đang build template GUI trong máy ảo tạm…".to_string(),
                    };
                }
                let manager_block = Arc::clone(&manager);
                let ops_block = Arc::clone(&ops);
                let state_block = Arc::clone(&state);
                tokio::task::spawn_blocking(move || {
                    let progress = |message: &str| {
                        let mut guard = state_block.lock().expect("gui_template_state poisoned");
                        if matches!(*guard, GuiTemplateState::Building { .. }) {
                            *guard = GuiTemplateState::Building {
                                message: message.to_string(),
                            };
                        }
                    };
                    ops_block
                        .build(&manager_block, &tarball, &progress)
                        .map(|_| ())
                })
                .await
                .map_err(|error| format!("tác vụ build template GUI bị hủy: {error}"))?
            }
            .await;
            let mut guard = state.lock().expect("gui_template_state poisoned");
            *guard = match result {
                Ok(()) => GuiTemplateState::Ready,
                Err(message) => GuiTemplateState::Failed { message },
            };
        });
    }

    /// Template GUI có đang được build trong máy ảo tạm `guitpl-` không.
    #[must_use]
    pub fn gui_template_building(&self) -> bool {
        matches!(
            *self
                .gui_template_state
                .lock()
                .expect("gui_template_state poisoned"),
            GuiTemplateState::Building { .. }
        )
    }

    /// Danh sách khả năng/giới hạn của từng tính năng máy ảo cho phiên
    /// (`VmStatusResult.features`), luôn đủ 9 mục theo thứ tự enum.
    #[must_use]
    pub fn session_features(&self, session_id: &str, status: &VmStatus) -> Vec<VmFeature> {
        let record = self.manager.record(session_id).ok().flatten();
        let spec = record.map(|record| record.spec).unwrap_or_default();
        let gui_session = if status.state == VmState::Running {
            self.gui_session_state(session_id)
        } else {
            GuiSessionState::Off
        };
        let (guestd, guestd_limitation) = self.guestd_feature_state(session_id, &spec);
        let inputs = windagent_vm_service::features::FeatureInputs {
            state: status.state,
            root: status.root,
            processors: spec.processors,
            memory_mib: spec.memory_mib,
            memory_capacity_mib: spec.memory_capacity_mib,
            gui: spec.gui,
            gui_template_ready: windagent_vm::gui_template::template_ready(self.manager.root()),
            gui_session,
            display_connected: self.display.status(session_id).guest_connected,
            guestd,
            guestd_limitation,
            network: status.preset,
        };
        windagent_vm_service::features::vm_features(&inputs)
    }

    /// Trạng thái phiên GUI hiện tại của phiên (`Off` nếu chưa khởi động).
    #[must_use]
    pub fn gui_session_state(&self, session_id: &str) -> GuiSessionState {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
            .unwrap_or(GuiSessionState::Off)
    }

    /// Xóa trạng thái phiên GUI của phiên (dùng khi VM dừng/xóa/boot lại).
    pub fn reset_gui_session(&self, session_id: &str) {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Chờ ngắn phiên GUI đang `Starting` chuyển sang `Ready` (hoặc kết thúc
    /// ở trạng thái khác) — dùng cho `vm/display_open` khi dùng chung X `:1`.
    pub async fn wait_gui_session_ready(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> GuiSessionState {
        let deadline = Instant::now() + timeout;
        loop {
            let state = self.gui_session_state(session_id);
            if state != GuiSessionState::Starting || Instant::now() >= deadline {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Bắt đầu phiên GUI trong nền cho phiên `gui` (idempotent; không chặn
    /// lệnh đầu của agent). Chỉ chạy khi đặc tả hiệu lực có `gui`, root và
    /// template GUI sẵn sàng; lỗi ghi `Failed` + log.
    pub async fn ensure_gui_session(self: &Arc<Self>, session_id: &str) {
        let Ok(Some(record)) = self.manager.record(session_id) else {
            return;
        };
        let template_ready = windagent_vm::gui_template::template_ready(self.manager.root());
        if windagent_vm::gui_session::gui_supported(&record.spec, template_ready).is_err() {
            return;
        }
        {
            let mut states = self
                .gui_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if states.contains_key(session_id) {
                return;
            }
            states.insert(session_id.to_string(), GuiSessionState::Starting);
        }
        let service = Arc::clone(self);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let ops = ServiceGuiOps {
                service: Arc::clone(&service),
            };
            let state = windagent_vm_service::gui::run_gui_session(
                &ops,
                &sid,
                windagent_vm::gui_session::GUI_SESSION_WIDTH,
                windagent_vm::gui_session::GUI_SESSION_HEIGHT,
                GuiPoll::default(),
            )
            .await;
            if let GuiSessionState::Failed { message } = &state {
                eprintln!("windagent-runtime-host: phiên GUI của {sid} lỗi: {message}");
            }
            service
                .gui_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(sid, state);
        });
    }
}
