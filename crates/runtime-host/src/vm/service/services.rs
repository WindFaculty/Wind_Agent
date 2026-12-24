use super::*;

impl VmService {
    /// Chạy dịch vụ nền trong guest qua định tuyến rảnh/exec: khi đang có
    /// exec, yêu cầu đi qua control của exec mới nhất thay vì mở kết nối điều
    /// khiển thứ hai (sẽ giết exec).
    pub async fn start_service(
        &self,
        owner_session_id: &str,
        name: &str,
        script: &str,
    ) -> Result<(), VmOperationError> {
        self.start_service_with_env(owner_session_id, name, script, &[])
            .await
    }

    /// Như [`Self::start_service`] nhưng kèm biến môi trường riêng của dịch vụ
    /// (vd. token xác thực màn hình; không đưa vào dòng lệnh).
    pub async fn start_service_with_env(
        &self,
        owner_session_id: &str,
        name: &str,
        script: &str,
        env: &[(String, String)],
    ) -> Result<(), VmOperationError> {
        let request = ServiceRequest::start(windagent_vm::service_spec_with_env(name, script, env));
        let reply = self
            .apply_service_waiting(owner_session_id, request, VM_RESOURCES_LOCK_WAIT)
            .await?;
        if let ServiceReply::State(state) = reply {
            eprintln!(
                "windagent-runtime-host: service {name} trong {owner_session_id}: running={} pid={:?}",
                state.running, state.pid
            );
        }
        Ok(())
    }

    /// Dịch vụ nền `name` của phiên có đang chạy trong guest không
    /// (`ServiceRequest::List` qua định tuyến rảnh/exec).
    pub async fn service_running(
        &self,
        owner_session_id: &str,
        name: &str,
    ) -> Result<bool, VmOperationError> {
        self.service_running_waiting(owner_session_id, name, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    pub(super) async fn service_running_waiting(
        &self,
        owner_session_id: &str,
        name: &str,
        lock_wait: Duration,
    ) -> Result<bool, VmOperationError> {
        let reply = self
            .apply_service_waiting(owner_session_id, ServiceRequest::List, lock_wait)
            .await?;
        match reply {
            ServiceReply::States(states) => Ok(states
                .iter()
                .any(|state| state.name == name && state.running)),
            _ => Err(VmOperationError::internal(
                "guest trả lời danh sách dịch vụ không hợp lệ".to_string(),
            )),
        }
    }

    /// Dừng dịch vụ nền trong guest (SIGTERM, sau 5 s thì SIGKILL) qua định
    /// tuyến rảnh/exec như [`Self::start_service`].
    pub async fn stop_service(
        &self,
        owner_session_id: &str,
        name: &str,
    ) -> Result<(), VmOperationError> {
        let request = ServiceRequest::stop(name, Duration::from_secs(5));
        self.apply_service_waiting(owner_session_id, request, VM_RESOURCES_LOCK_WAIT)
            .await?;
        Ok(())
    }

    pub(super) async fn apply_service_waiting(
        &self,
        owner_session_id: &str,
        request: ServiceRequest,
        lock_wait: Duration,
    ) -> Result<ServiceReply, VmOperationError> {
        let retry_deadline = Instant::now() + lock_wait;
        loop {
            let lock = self.vm_lock(owner_session_id).await;
            if let Ok(_guard) = lock.try_lock() {
                let manager = Arc::clone(&self.manager);
                let sid = owner_session_id.to_string();
                let request = request.clone();
                return tokio::task::spawn_blocking(
                    move || -> Result<ServiceReply, Box<VmOperationError>> {
                        let status = manager
                            .status(&sid)
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                        if status.state != VmState::Running {
                            let message = format!(
                                "máy ảo phiên {sid} đang {} (chưa chạy)",
                                status.state.as_str()
                            );
                            eprintln!("windagent-runtime-host: dịch vụ VM thất bại: {message}");
                            return Err(Box::new(VmOperationError::not_found(message)));
                        }
                        manager
                            .apply_service_request(&sid, &request, VM_RESOURCES_OP_TIMEOUT)
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))
                    },
                )
                .await
                .map_err(|error| VmOperationError::join("tác vụ dịch vụ VM bị hủy", error))?
                .map_err(|error| *error);
            }
            if let Some(control) = self.exec_registry.latest_control(owner_session_id) {
                let deadline = Instant::now() + EXEC_RESOURCES_DEADLINE;
                let (reply, rx) = oneshot::channel();
                if control
                    .send(ExecRequest::Service {
                        request: request.clone(),
                        deadline,
                        reply,
                    })
                    .is_ok()
                {
                    match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
                        Ok(Ok(Ok(reply))) => return Ok(reply),
                        Ok(Ok(Err(error))) => {
                            let message =
                                format!("dịch vụ VM phiên {owner_session_id} lỗi: {error}");
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::internal(message));
                        }
                        Ok(Err(_)) => {}
                        Err(_) => {
                            let message =
                                format!("dịch vụ VM phiên {owner_session_id} quá hạn chờ exec");
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::timeout(message));
                        }
                    }
                }
            }
            if Instant::now() >= retry_deadline {
                let message = format!(
                    "VM phiên {owner_session_id} đang bận đồng bộ, không chạy được dịch vụ trong {} s",
                    lock_wait.as_secs()
                );
                eprintln!("windagent-runtime-host: {message}");
                return Err(VmOperationError::timeout(message));
            }
            tokio::time::sleep(VM_RESOURCES_RETRY_INTERVAL).await;
        }
    }

    pub(super) async fn persist_online_processors(&self, owner_session_id: &str, cpus: u32) {
        let manager = Arc::clone(&self.manager);
        let sid = owner_session_id.to_string();
        match tokio::task::spawn_blocking(move || manager.set_online_processors(&sid, Some(cpus)))
            .await
        {
            Ok(Ok(())) => {}
            Ok(Err(windagent_vm::VmError::NotFound(_))) => {}
            Ok(Err(error)) => eprintln!(
                "windagent-runtime-host: lưu online_processors={cpus} cho VM {owner_session_id} lỗi: {error}"
            ),
            Err(error) => eprintln!(
                "windagent-runtime-host: tác vụ lưu online_processors cho VM {owner_session_id} bị hủy: {error}"
            ),
        }
    }
}
