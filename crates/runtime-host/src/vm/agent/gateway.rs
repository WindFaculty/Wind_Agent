use super::*;

/// Cầu nối TCP loopback ổn định cho cổng gateway của một `AgentVm` (G7 P5):
/// OpenVMM mở đúng `gateway_port` trong firewall lúc boot; cầu nối giữ cổng
/// đó và chuyển tiếp sang cổng động hiện tại của `LoopbackGateway` (có thể
/// đổi khi lease xoay hoặc sau khi host khởi động lại) mà không cần boot lại VM.
pub(super) struct GatewayBridge {
    port: u16,
    target_port: Arc<AtomicU16>,
    cancel: CancellationToken,
    task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl GatewayBridge {
    pub(super) async fn bind(preferred_port: Option<u16>) -> std::io::Result<Arc<Self>> {
        let listener = match preferred_port {
            Some(port) => TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?,
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let port = listener.local_addr()?.port();
        let target_port = Arc::new(AtomicU16::new(0));
        let cancel = CancellationToken::new();
        let target_bg = Arc::clone(&target_port);
        let cancel_bg = cancel.clone();
        let handle = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = cancel_bg.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((mut inbound, _)) = accepted else {
                    if cancel_bg.is_cancelled() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let dst_port = target_bg.load(Ordering::SeqCst);
                if dst_port == 0 {
                    drop(inbound);
                    continue;
                }
                tokio::spawn(async move {
                    if let Ok(mut outbound) =
                        TcpStream::connect((Ipv4Addr::LOCALHOST, dst_port)).await
                    {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        });
        Ok(Arc::new(Self {
            port,
            target_port,
            cancel,
            task: StdMutex::new(Some(handle)),
        }))
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn set_target_port(&self, port: u16) {
        self.target_port.store(port, Ordering::SeqCst);
    }

    pub(super) fn shutdown_sync(&self) {
        self.cancel.cancel();
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for GatewayBridge {
    fn drop(&mut self) {
        self.shutdown_sync();
    }
}

impl AgentVmService {
    pub(super) async fn ensure_gateway_bridge(
        &self,
        name: &str,
        preferred_port: Option<u16>,
    ) -> Result<Arc<GatewayBridge>, String> {
        if let Some(existing) = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
        {
            return Ok(existing);
        }
        let bridge = GatewayBridge::bind(preferred_port).await.map_err(|error| {
            format!(
                "Không bind được cầu gateway loopback cho máy ảo dùng chung {name} (cổng {:?}): {error}",
                preferred_port
            )
        })?;
        self.gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_string(), Arc::clone(&bridge));
        Ok(bridge)
    }

    pub(super) fn drop_gateway_bridge(&self, name: &str) {
        if let Some(bridge) = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name)
        {
            bridge.shutdown_sync();
        }
    }

    /// Trỏ cầu gateway của `AgentVm` sang cổng `target_port` của `LoopbackGateway`
    /// và trả về cổng `gateway_port` mà guest gọi tại `http://10.0.0.1:<port>/v1`.
    pub async fn set_gateway_target(&self, vm: &str, target_port: u16) -> Result<u16, String> {
        validate_vm_name(vm)?;
        let bridge = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "Máy ảo dùng chung {vm} chưa có cổng gateway loopback mở trong firewall; hãy dừng và khởi động lại máy ảo dùng chung"
                )
            })?;
        bridge.set_target_port(target_port);
        Ok(bridge.port())
    }

    /// Cổng gateway host-loopback đã mở trong firewall của `AgentVm` (nếu có).
    #[must_use]
    pub fn gateway_port(&self, vm: &str) -> Option<u16> {
        self.gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .map(|bridge| bridge.port())
    }
}
