use super::*;

/// Hạn chờ khóa VM khi chưa có exec nhưng VM đang bận (đồng bộ tệp…).
pub(super) const VM_RESOURCES_LOCK_WAIT: Duration = Duration::from_secs(10);

/// Chu kỳ thử lại khi khóa VM đang bận mà chưa có exec.
pub(super) const VM_RESOURCES_RETRY_INTERVAL: Duration = Duration::from_millis(200);

/// Hạn cho một lời gọi `set_resources` vào guest agent khi VM rảnh.
pub(super) const VM_RESOURCES_OP_TIMEOUT: Duration = Duration::from_secs(10);

/// Hạn cho yêu cầu đổi tài nguyên gửi kèm exec đang chạy.
pub(super) const EXEC_RESOURCES_DEADLINE: Duration = Duration::from_secs(10);

/// Trần mặc định cho capacity RAM dự trữ (MiB) và tỉ lệ RAM vật lý host.
pub(super) const DEFAULT_MEMORY_CAPACITY_LIMIT_MIB: u64 = 16_384;

pub(super) const HOST_MEMORY_CAPACITY_PERCENT: u64 = 75;

/// Khối RAM của guest hotplug (MiB): mọi mục tiêu RAM phải cùng lệch khối.
pub(super) const MEMORY_BLOCK_MIB: u64 = 128;

pub(super) fn align_memory_up_mib(value: u64) -> u64 {
    value.div_ceil(MEMORY_BLOCK_MIB) * MEMORY_BLOCK_MIB
}

/// Tổng RAM vật lý của host (MiB), 0 nếu không đọc được/không phải Windows.
pub(crate) fn host_total_memory_mib() -> u64 {
    #[cfg(windows)]
    {
        use std::mem::size_of;
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` hợp lệ với `dwLength` đã đặt; gọi API Win32 đồng bộ.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 {
            status.ullTotalPhys / (1024 * 1024)
        } else {
            0
        }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Capacity RAM mặc định (MiB) khi tạo VM: `min(max(ram*4, ram), 16384,
/// 75% RAM vật lý host)`, làm tròn xuống bội 128 nhưng không dưới `ram`.
#[must_use]
pub fn default_memory_capacity_mib(ram_mib: u64, host_total_mib: u64) -> u64 {
    let ram_mib = ram_mib.max(1);
    let desired = ram_mib
        .saturating_mul(4)
        .max(ram_mib)
        .min(DEFAULT_MEMORY_CAPACITY_LIMIT_MIB);
    let host_cap = host_total_mib.saturating_mul(HOST_MEMORY_CAPACITY_PERCENT) / 100;
    let target = desired.min(host_cap).max(ram_mib);
    let rounded = (target / 128) * 128;
    if rounded >= ram_mib {
        rounded
    } else {
        ram_mib.div_ceil(128) * 128
    }
}

/// Các bước I/O của một lần đổi RAM, tách ra để test thứ tự bằng bản giả.
pub(super) trait MemoryOps: Send + Sync {
    fn query(&self) -> BoxFuture<'_, Result<MemoryState, VmOperationError>>;
    fn set_plugged(&self, bytes: u64) -> BoxFuture<'_, Result<MemoryState, VmOperationError>>;
    fn apply_guest(&self, change: MemoryChange) -> BoxFuture<'_, Result<(), VmOperationError>>;
}

/// Bản thật của [`MemoryOps`] gọi manager/service của phiên.
pub(super) struct RealMemoryOps<'a> {
    service: &'a VmService,
    owner_session_id: &'a str,
}

impl MemoryOps for RealMemoryOps<'_> {
    fn query(&self) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
        let manager = Arc::clone(&self.service.manager);
        let sid = self.owner_session_id.to_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || -> Result<MemoryState, Box<VmOperationError>> {
                let status = manager
                    .status(&sid)
                    .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                if status.state != VmState::Running {
                    let message = format!(
                        "máy ảo phiên {sid} đang {} (chưa chạy)",
                        status.state.as_str()
                    );
                    eprintln!("windagent-runtime-host: đổi RAM VM thất bại: {message}");
                    return Err(Box::new(VmOperationError::not_found(message)));
                }
                manager
                    .query_memory(&sid, VM_RESOURCES_OP_TIMEOUT)
                    .map_err(|e| Box::new(VmOperationError::from_vm(e)))
            })
            .await
            .map_err(|error| VmOperationError::join("tác vụ đổi RAM VM bị hủy", error))?
            .map_err(|error| *error)
        })
    }

    fn set_plugged(&self, bytes: u64) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
        let manager = Arc::clone(&self.service.manager);
        let sid = self.owner_session_id.to_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                manager.set_plugged_memory(&sid, bytes, VM_RESOURCES_OP_TIMEOUT)
            })
            .await
            .map_err(|error| VmOperationError::join("tác vụ cắm RAM VM bị hủy", error))?
            .map_err(VmOperationError::from_vm)
        })
    }

    fn apply_guest(&self, change: MemoryChange) -> BoxFuture<'_, Result<(), VmOperationError>> {
        let service = self.service;
        let owner = self.owner_session_id.to_string();
        Box::pin(async move {
            let remove = change.action == MemoryAction::Remove;
            service
                .apply_resource_routed(&owner, None, Some(change), VM_RESOURCES_LOCK_WAIT)
                .await
                .map(|_| ())
                .map_err(|error| {
                    if remove {
                        VmOperationError::invalid(format!(
                            "guest chưa nhả được RAM tại {:#x} (+{} MiB): {}. Kernel cần MEMORY_HOTREMOVE để giảm RAM khi đang chạy",
                            change.base,
                            change.size >> 20,
                            error.message
                        ))
                    } else {
                        error
                    }
                })
        })
    }
}

pub(super) async fn run_memory_plan_with(
    ops: &dyn MemoryOps,
    total_mib: u64,
) -> Result<(), VmOperationError> {
    let state = ops.query().await?;
    let steps = memory_plan(&state, total_mib).map_err(VmOperationError::from_vm)?;
    for step in steps {
        match step {
            MemoryPlanStep::SetPlugged(bytes) => {
                ops.set_plugged(bytes).await?;
            }
            MemoryPlanStep::Guest(change) => {
                ops.apply_guest(change).await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn set_memory_serialized(
    lock: &tokio::sync::Mutex<()>,
    ops: &dyn MemoryOps,
    total_mib: u64,
) -> Result<(), VmOperationError> {
    let _guard = lock.lock().await;
    run_memory_plan_with(ops, total_mib).await
}

impl VmService {
    /// Đổi (hoặc chỉ đọc khi `online_cpus == None`) số vCPU online của VM.
    /// Khi VM rảnh: giữ khóa VM rồi gọi `VmManager::set_resources` (mở kết
    /// nối điều khiển thứ hai lúc đang exec sẽ giết exec). Khi có exec đang
    /// chạy: gửi yêu cầu vào control của exec mới nhất. Khóa bận mà không có
    /// exec (đang đồng bộ…) thì thử lại tối đa 10 s.
    pub async fn set_resources(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
    ) -> Result<VmResourceState, ErrorCode> {
        self.set_resources_waiting(owner_session_id, online_cpus, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    pub(super) async fn set_resources_waiting(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
        lock_wait: Duration,
    ) -> Result<VmResourceState, ErrorCode> {
        self.apply_resource_waiting(owner_session_id, online_cpus, None, lock_wait)
            .await
            .map_err(|error| {
                eprintln!(
                    "windagent-runtime-host: đổi tài nguyên VM phiên {owner_session_id} lỗi ({}): {}",
                    error.code.as_str(),
                    error.message
                );
                error.code
            })
    }

    /// Như [`Self::apply_resource_routed`] nhưng giữ resource lock theo phiên
    /// trọn lượt (dùng cho đường đặt tay/query tài nguyên).
    pub(super) async fn apply_resource_waiting(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        lock_wait: Duration,
    ) -> Result<VmResourceState, VmOperationError> {
        let lock = self.resource_lock(owner_session_id).await;
        let _guard = lock.lock().await;
        self.apply_resource_routed(owner_session_id, online_cpus, memory, lock_wait)
            .await
    }

    /// Gửi một yêu cầu tài nguyên tới guest: rảnh thì giữ khóa VM và gọi
    /// thẳng manager; đang exec thì đi qua control của exec mới nhất để không
    /// mở kết nối điều khiển thứ hai (sẽ giết exec). Khóa bận không có exec
    /// thì thử lại tới `lock_wait`. Người gọi phải giữ resource lock (hoặc
    /// gọi qua [`Self::apply_resource_waiting`]).
    pub(super) async fn apply_resource_routed(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        lock_wait: Duration,
    ) -> Result<VmResourceState, VmOperationError> {
        if online_cpus == Some(0) {
            return Err(VmOperationError::invalid(
                "số vCPU online phải từ 1 trở lên",
            ));
        }
        let retry_deadline = Instant::now() + lock_wait;
        loop {
            let lock = self.vm_lock(owner_session_id).await;
            if let Ok(_guard) = lock.try_lock() {
                let manager = Arc::clone(&self.manager);
                let sid = owner_session_id.to_string();
                return tokio::task::spawn_blocking(
                    move || -> Result<VmResourceState, Box<VmOperationError>> {
                        let status = manager
                            .status(&sid)
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                        if status.state != VmState::Running {
                            let message = format!(
                                "máy ảo phiên {sid} đang {} (chưa chạy)",
                                status.state.as_str()
                            );
                            eprintln!(
                                "windagent-runtime-host: đổi tài nguyên VM thất bại: {message}"
                            );
                            return Err(Box::new(VmOperationError::not_found(message)));
                        }
                        let state = manager
                            .apply_resource_request(
                                &sid,
                                online_cpus,
                                memory,
                                VM_RESOURCES_OP_TIMEOUT,
                            )
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                        if let Some(cpus) = online_cpus
                            && let Err(error) = manager.set_online_processors(&sid, Some(cpus))
                            && !matches!(error, windagent_vm::VmError::NotFound(_))
                        {
                            eprintln!(
                                "windagent-runtime-host: lưu online_processors={cpus} cho VM {sid} lỗi: {error}"
                            );
                        }
                        Ok(state)
                    },
                )
                .await
                .map_err(|error| {
                    VmOperationError::join("tác vụ đổi tài nguyên VM bị hủy", error)
                })?
                .map_err(|error| *error);
            }
            if let Some(control) = self.exec_registry.latest_control(owner_session_id) {
                let deadline = Instant::now() + EXEC_RESOURCES_DEADLINE;
                let (reply, rx) = oneshot::channel();
                if control
                    .send(ExecRequest::Resources {
                        online_cpus,
                        memory,
                        deadline,
                        reply,
                    })
                    .is_ok()
                {
                    match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
                        Ok(Ok(Ok(state))) => {
                            if let Some(cpus) = online_cpus {
                                self.persist_online_processors(owner_session_id, cpus).await;
                            }
                            return Ok(state);
                        }
                        Ok(Ok(Err(error))) => {
                            let message =
                                format!("đổi tài nguyên VM phiên {owner_session_id} lỗi: {error}");
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::internal(message));
                        }
                        Ok(Err(_)) => {}
                        Err(_) => {
                            let message = format!(
                                "đổi tài nguyên VM phiên {owner_session_id} quá hạn chờ exec"
                            );
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::timeout(message));
                        }
                    }
                }
            }
            if Instant::now() >= retry_deadline {
                let message = format!(
                    "VM phiên {owner_session_id} đang bận đồng bộ, không đổi được tài nguyên trong {} s",
                    lock_wait.as_secs()
                );
                eprintln!("windagent-runtime-host: {message}");
                return Err(VmOperationError::timeout(message));
            }
            tokio::time::sleep(VM_RESOURCES_RETRY_INTERVAL).await;
        }
    }

    /// Đặt tổng RAM guest (MiB) khi đang chạy. Bước host (`query_memory`/
    /// `set_plugged_memory`) gọi thẳng cổng quản lý bất kể có exec; bước guest
    /// (Add/Remove khối) đi đường rảnh hoặc exec control. Thứ tự an toàn do
    /// `memory_plan` quyết định: tăng = host trước rồi guest; giảm = guest
    /// trước, chỉ rút host khi guest thành công. Giữ resource lock trọn chuỗi
    /// query→cắm host→nạp guest để không xen với autoscale/thao tác tay khác.
    pub async fn set_memory(
        &self,
        owner_session_id: &str,
        total_mib: u64,
    ) -> Result<(), VmOperationError> {
        let lock = self.resource_lock(owner_session_id).await;
        let ops = RealMemoryOps {
            service: self,
            owner_session_id,
        };
        set_memory_serialized(lock.as_ref(), &ops, total_mib).await
    }

    /// Như [`Self::set_memory`] nhưng người gọi đã giữ resource lock của phiên
    /// (đường autoscale).
    pub(super) async fn set_memory_under_lock(
        &self,
        owner_session_id: &str,
        total_mib: u64,
    ) -> Result<(), VmOperationError> {
        let ops = RealMemoryOps {
            service: self,
            owner_session_id,
        };
        run_memory_plan_with(&ops, total_mib).await
    }
}
