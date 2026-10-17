use super::*;

impl AppCore {
    // -- process lifecycle -------------------------------------------------

    /// Ensure a host is reachable: reuse a live host, else spawn one from the
    /// sibling binary and wait for readiness with a deadline.
    pub fn ensure_host(&mut self) -> Result<HostStatus, AppError> {
        if let Some(status) = self.live_status() {
            return Ok(status);
        }
        let workspace = self.workspace_root()?;
        self.spawn_router(&workspace)?;
        self.spawn_host(&workspace)?;
        self.wait_for_host(HOST_READY_TIMEOUT)
    }

    /// Status without spawning anything.
    pub fn host_status(&mut self) -> HostStatus {
        self.live_status().unwrap_or_else(|| HostStatus {
            reachable: false,
            pid: self.settings.host_pid,
            generation: None,
            protocol_version: None,
            schema_version: None,
            emergency_stopped: false,
            degraded: false,
            degraded_reason: None,
            spawned_by_app: self.host.is_some(),
            note: "host is not reachable on this channel".to_string(),
        })
    }

    pub(super) fn live_status(&mut self) -> Option<HostStatus> {
        let health = self.health().ok()?;
        Some(self.status_from_health(health))
    }

    pub(super) fn status_from_health(&mut self, health: HealthView) -> HostStatus {
        self.host_generation = Some(health.host_generation);
        HostStatus {
            reachable: true,
            pid: Some(health.pid),
            generation: Some(health.host_generation),
            protocol_version: Some(health.protocol_version),
            schema_version: Some(health.schema_version),
            emergency_stopped: health.emergency_stopped,
            degraded: health.degraded,
            degraded_reason: health.degraded_reason.clone(),
            spawned_by_app: self.host.is_some(),
            note: format!(
                "host ready (pid {}, generation {}, schema v{})",
                health.pid, health.host_generation, health.schema_version
            ),
        }
    }

    pub fn health(&mut self) -> Result<HealthView, AppError> {
        let channel = self.pipe_name();
        if let Some(client) = self.client.as_mut() {
            if let Ok(health) = client.health() {
                self.host_generation = Some(health.host_generation);
                return Ok(health);
            }
        }
        match PipeTransport::connect(&channel, Self::pipe_options()) {
            Ok(transport) => {
                let mut client = Self::build_client(transport);
                let health = client.health()?;
                self.host_generation = Some(health.host_generation);
                self.client = Some(client);
                Ok(health)
            }
            Err(error) => Err(AppError::HostUnavailable(error.to_string())),
        }
    }

    pub(super) fn spawn_host(&mut self, workspace: &str) -> Result<(), AppError> {
        let executable = locate_binary("wind-host", "WIND_HOST_BIN")?;
        let log_dir = self.app_data_dir.join("logs");
        fs::create_dir_all(&log_dir)?;
        let stdout = fs::File::create(log_dir.join("wind-host.out.log"))?;
        let stderr = fs::File::create(log_dir.join("wind-host.err.log"))?;
        let mut command = Command::new(&executable);
        command
            .arg("--channel")
            .arg(self.pipe_name())
            .arg("--workspace")
            .arg(workspace)
            .arg("--max-clients")
            .arg("16")
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        if let Some(endpoint) = &self.router_endpoint {
            command.env("WIND_ROUTER_URL", endpoint);
            // Router telemetry (provider health / physical attempts) lives in
            // the sidecar's DB; the host reads it read-only. Same path format
            // `spawn_router` passes to the router process.
            command.env(
                "WIND_ROUTER_DB",
                Path::new(workspace).join(".wind").join("router.db"),
            );
        }
        detach(&mut command);
        let child = command.spawn().map_err(|error| {
            AppError::HostUnavailable(format!("spawn {} failed: {error}", executable.display()))
        })?;
        self.settings.host_pid = Some(child.id());
        let _ = self.save_settings();
        self.host = Some(child);
        Ok(())
    }

    pub(super) fn wait_for_host(&mut self, timeout: Duration) -> Result<HostStatus, AppError> {
        let channel = self.pipe_name();
        let deadline = Instant::now() + timeout;
        loop {
            match PipeTransport::connect(&channel, Self::pipe_options()) {
                Ok(transport) => {
                    let mut client = Self::build_client(transport);
                    match client.health() {
                        Ok(health) => {
                            let status = self.status_from_health(health);
                            self.client = Some(client);
                            return Ok(status);
                        }
                        Err(error) => {
                            if Instant::now() >= deadline {
                                let diagnostic = self.host_failure_diagnostic();
                                return Err(AppError::HostUnavailable(format!(
                                    "host accepted the pipe but health failed: {error}{diagnostic}"
                                )));
                            }
                        }
                    }
                }
                Err(error) => {
                    if Instant::now() >= deadline {
                        let diagnostic = self.host_failure_diagnostic();
                        return Err(AppError::HostUnavailable(format!(
                            "host did not become ready within {}s: {error}{diagnostic}",
                            timeout.as_secs(),
                        )));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Add bounded host-exit and log context to a readiness failure. This is
    /// deliberately renderer-safe: diagnostics are redacted before exposure.
    pub(super) fn host_failure_diagnostic(&mut self) -> String {
        let exit = self
            .host
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten())
            .map(|status| format!("; host exited with {status}"))
            .unwrap_or_default();
        let stderr = read_log_tail(&self.app_data_dir.join("logs").join("wind-host.err.log"));
        if stderr.is_empty() {
            exit
        } else {
            let (redacted, _) = redact(&stderr.join(" | "));
            format!("{exit}; host stderr: {redacted}")
        }
    }

    /// Stop the host *this app instance spawned*, then the router it spawned
    /// alongside it. A host or router from an earlier session is never killed by
    /// pid guessing.
    pub fn stop_host(&mut self) -> Result<bool, AppError> {
        let stopped = match self.host.take() {
            Some(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
                self.client = None;
                self.settings.host_pid = None;
                self.runs.clear();
                let _ = self.save_settings();
                true
            }
            None => false,
        };
        self.stop_router();
        Ok(stopped)
    }

    /// Stop the router *this app instance spawned* and forget its endpoint.
    /// Without this the `wind-router` process outlives `stop_host`, and the next
    /// `ensure_host` short-circuits in `spawn_router` — so the new host inherits
    /// `WIND_ROUTER_URL` pointing at the previous session's router (or at a dead
    /// port once that orphan exits). Host first, router second: the host may
    /// still be serving the operations that need the router.
    fn stop_router(&mut self) {
        if let Some(mut child) = self.router.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.router_endpoint = None;
    }

    #[cfg(test)]
    pub(super) fn stub_router_endpoint(&mut self, endpoint: &str) {
        self.router_endpoint = Some(endpoint.to_string());
    }

    /// A router is started only when the workspace (or the environment) has a
    /// production router config; otherwise the host uses its in-process
    /// gateway and the UI reports the router as not configured.
    pub fn router_status(&self) -> RouterStatus {
        let configured = self.router_config_path().is_some();
        if !configured {
            return RouterStatus {
                configured: false,
                reachable: false,
                endpoint: None,
                pid: None,
                note: "no router config (config/router.json or WIND_ROUTER_CONFIG); \
                       the host uses its in-process provider gateway"
                    .to_string(),
            };
        }
        let endpoint = self.router_endpoint.clone();
        let reachable = endpoint
            .as_deref()
            .is_some_and(|url| tcp_reachable(url).unwrap_or(false));
        RouterStatus {
            configured: true,
            reachable,
            endpoint,
            pid: self.router.as_ref().map(Child::id),
            note: if reachable {
                "router process is serving".to_string()
            } else {
                "router config present but the router is not reachable".to_string()
            },
        }
    }

    pub(super) fn router_config_path(&self) -> Option<PathBuf> {
        if let Ok(explicit) = std::env::var("WIND_ROUTER_CONFIG") {
            let path = PathBuf::from(explicit);
            if path.is_file() {
                return Some(path);
            }
        }
        let workspace = self.settings.workspace_root.as_ref()?;
        let candidate = Path::new(workspace).join("config").join("router.json");
        candidate.is_file().then_some(candidate)
    }

    pub(super) fn spawn_router(&mut self, workspace: &str) -> Result<(), AppError> {
        if self.router_endpoint.is_some() || self.router.is_some() {
            return Ok(());
        }
        let Some(config) = self.router_config_path() else {
            return Ok(());
        };
        let address = std::env::var("WIND_ROUTER_ADDR")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "127.0.0.1:8099".to_string());
        let endpoint = format!("http://{address}");
        let executable = locate_binary("wind-router", "WIND_ROUTER_BIN")?;
        let log_dir = self.app_data_dir.join("logs");
        fs::create_dir_all(&log_dir)?;
        let stdout = fs::File::create(log_dir.join("wind-router.out.log"))?;
        let stderr = fs::File::create(log_dir.join("wind-router.err.log"))?;
        let mut command = Command::new(&executable);
        command
            .env("WIND_ROUTER_CONFIG", &config)
            .env("WIND_ROUTER_ADDR", &address)
            .env(
                "WIND_ROUTER_DB",
                Path::new(workspace).join(".wind").join("router.db"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        detach(&mut command);
        let child = command.spawn().map_err(|error| {
            AppError::HostUnavailable(format!("spawn {} failed: {error}", executable.display()))
        })?;
        self.router = Some(child);
        self.router_endpoint = Some(endpoint.clone());
        let deadline = Instant::now() + ROUTER_READY_TIMEOUT;
        while Instant::now() < deadline {
            if tcp_reachable(&endpoint).unwrap_or(false) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Keep the endpoint (the host may still connect later); the status
        // reports the router as unreachable instead of pretending.
        Ok(())
    }
}
