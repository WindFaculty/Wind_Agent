use super::*;

impl AgentVmService {
    pub(super) fn validate_service_name(name: &str) -> Result<(), String> {
        if name.is_empty()
            || name.len() > 32
            || name == "."
            || name == ".."
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(format!("tên dịch vụ phiên không hợp lệ: {name:?}"));
        }
        Ok(())
    }

    /// Chạy một dịch vụ nền dài hạn của phiên trong guestd (script tự ghi
    /// pidfile/log trong `/agents/<sid>/run/`).
    pub async fn start_service_with_env(
        &self,
        vm: &str,
        session_id: &str,
        name: &str,
        script: &str,
        env: &[(String, String)],
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let argv = vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
        let command = session_spawn_command(session_id, &argv)?;
        let env = session_spawn_env(session_id, env)?;
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command,
            cwd: format!("/agents/{session_id}/work"),
            env,
            stdin: false,
            pty: None,
            timeout_ms: None,
            tag: Some(format!("agent-vm-service:{session_id}:{name}")),
        };
        let handle = self
            .guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)?;
        drop(handle);
        Ok(())
    }

    /// Dịch vụ `name` của phiên có đang chạy trong guest không.
    pub async fn service_running(
        &self,
        vm: &str,
        session_id: &str,
        name: &str,
    ) -> Result<bool, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        let script = format!(
            "pidfile=/agents/{session_id}/run/{name}.pid; if [ -r \"$pidfile\" ]; then pid=$(cat \"$pidfile\" 2>/dev/null || true); if [ -n \"$pid\" ] && kill -0 \"$pid\" 2>/dev/null; then echo running; exit 0; fi; fi; echo stopped"
        );
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        Ok(String::from_utf8_lossy(&output.stdout).trim() == "running")
    }

    /// Dừng dịch vụ `name` của phiên (SIGTERM nhóm tiến trình, sau 5 s SIGKILL).
    pub async fn stop_service(&self, vm: &str, session_id: &str, name: &str) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        if !self.guestd.status(vm).connected {
            return Ok(());
        }
        let script = format!(
            "pidfile=/agents/{session_id}/run/{name}.pid; if [ -r \"$pidfile\" ]; then pid=$(cat \"$pidfile\" 2>/dev/null || true); if [ -n \"$pid\" ]; then kill -TERM -\"$pid\" 2>/dev/null || kill -TERM \"$pid\" 2>/dev/null || true; i=0; while kill -0 \"$pid\" 2>/dev/null && [ \"$i\" -lt 50 ]; do sleep 0.1; i=$((i+1)); done; kill -KILL -\"$pid\" 2>/dev/null || kill -KILL \"$pid\" 2>/dev/null || true; fi; rm -f \"$pidfile\"; fi; exit 0"
        );
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không dừng được dịch vụ {name} của phiên {session_id}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Đọc `max_bytes` cuối nhật ký dịch vụ `name` của phiên.
    pub async fn service_log(
        &self,
        vm: &str,
        session_id: &str,
        name: &str,
        max_bytes: u32,
    ) -> Result<Vec<u8>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        let script = format!(
            "if [ -r /agents/{session_id}/run/{name}.log ]; then tail -c {max_bytes} /agents/{session_id}/run/{name}.log; fi"
        );
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        Ok(output.stdout)
    }

    /// Cài gói GUI + cua-driver một lần vào máy ảo dùng chung (idempotent).
    pub(super) async fn install_shared_gui_on_vm(&self, vm: &str) -> Result<(), String> {
        let output = self
            .run_guest_command(
                vm,
                &windagent_vm::gui_session::shared_gui_install_script(),
                Duration::from_secs(1800),
            )
            .await?;
        if output.exit_code != Some(0) {
            let detail = stderr_tail(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let tail: Vec<&str> = stdout.lines().rev().take(6).collect();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            return Err(format!(
                "cài gói GUI trong máy ảo dùng chung lỗi (mã {:?}): {detail}{}",
                output.exit_code,
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(" | {tail}")
                }
            ));
        }
        Ok(())
    }

    /// Nạp một phiên vào AgentVm đang chạy: kiểm tra admission (đĩa trống
    /// từ 15% trở lên, MemAvailable từ 512 MiB trở lên), tạo
    /// `/agents/<sid>/{work,home,tmp,journal}` và cgroup v2
    /// `/sys/fs/cgroup/windagent/<sid>` (thiếu cgroup v2 thì chỉ tạo thư mục
    /// và ghi pid). KHÔNG khởi động lại máy ảo.
    pub async fn attach_session(&self, vm: &str, session_id: &str) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        let status = tokio::task::spawn_blocking(move || manager.status(&vm_name))
            .await
            .map_err(|e| format!("tác vụ kiểm tra máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?;
        if status.state != VmState::Running {
            return Err(format!(
                "Máy ảo dùng chung {vm} chưa chạy ({}); hãy khởi động máy ảo trước khi nạp phiên {session_id}",
                status.state.as_str()
            ));
        }
        if !self.guestd.status(vm).connected {
            self.ensure_guestd_reattach(vm).await?;
        }
        let disk = self.disk_usage_fresh(vm).await?;
        let (_, mem_available_kib) = self.read_meminfo(vm).await?;
        if let Some(message) =
            admission_refusal(disk.total_bytes, disk.free_bytes, mem_available_kib)
        {
            return Err(message);
        }
        let script = attach_session_script(session_id)?;
        let output = self
            .run_guest_command(vm, &script, AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không tạo được thư mục/cgroup cho phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        self.clear_disk_cache(vm);
        Ok(())
    }

    /// Chạy `argv` trong phiên `session_id` qua guestd: cwd `/agents/<sid>/work`,
    /// `HOME=/agents/<sid>/home`, `TMPDIR=/agents/<sid>/tmp`, quyền root, và
    /// đưa chính tiến trình vào cgroup của phiên (fallback ghi pid ra
    /// `/agents/<sid>/pids` khi guest không có cgroup v2).
    pub async fn spawn_in_session(
        &self,
        vm: &str,
        session_id: &str,
        argv: &[String],
        env: &[(String, String)],
    ) -> Result<ExecHandle, String> {
        self.spawn_in_session_with_stdin(vm, session_id, argv, env, false, None)
            .await
    }

    /// Như [`Self::spawn_in_session`] nhưng cho phép bật `stdin` và đặt `tag`
    /// riêng (dùng bởi `VmSessionProxy` cho kênh JSON-RPC `guest-runtime` và
    /// giải nén workspace tar qua stdin, G7 P5).
    pub async fn spawn_in_session_with_stdin(
        &self,
        vm: &str,
        session_id: &str,
        argv: &[String],
        env: &[(String, String)],
        stdin: bool,
        tag: Option<String>,
    ) -> Result<ExecHandle, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let command = session_spawn_command(session_id, argv)?;
        let env = session_spawn_env(session_id, env)?;
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command,
            cwd: format!("/agents/{session_id}/work"),
            env,
            stdin,
            pty: None,
            timeout_ms: None,
            tag: Some(tag.unwrap_or_else(|| format!("agent-vm:{session_id}"))),
        };
        self.guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)
    }

    /// Ghi dữ liệu vào stdin của một exec đang mở trong `AgentVm`.
    pub async fn write_stdin(
        &self,
        vm: &str,
        exec_id: &str,
        data: &[u8],
        close: bool,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        self.guestd
            .write_stdin_waiting(vm, exec_id, data, close)
            .await
            .map_err(|error| format!("Ghi stdin cho exec {exec_id} trong {vm} thất bại: {error}"))
    }

    /// Liệt kê các exec còn trong sổ của guestd trên `AgentVm` (dùng để gắn lại).
    pub async fn list_execs(&self, vm: &str) -> Result<Vec<ExecRecord>, String> {
        validate_vm_name(vm)?;
        self.guestd
            .list_execs(vm)
            .await
            .map_err(|error| format!("Không đọc được danh sách exec của {vm}: {error}"))
    }

    /// Gắn lại một exec đang chạy trong `AgentVm` từ offset stdout/stderr chỉ định.
    pub async fn attach_exec_from(
        &self,
        vm: &str,
        exec_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<ExecHandle, String> {
        validate_vm_name(vm)?;
        self.guestd
            .attach_from(vm, exec_id, stdout_offset, stderr_offset)
            .await
            .map_err(|error| format!("Không gắn lại được exec {exec_id} trong {vm}: {error}"))
    }

    /// Gửi tín hiệu POSIX tới một exec đang chạy trong `AgentVm`.
    pub async fn signal_exec(&self, vm: &str, exec_id: &str, signal: Signal) -> Result<(), String> {
        validate_vm_name(vm)?;
        self.guestd
            .signal(vm, exec_id, signal)
            .await
            .map_err(|error| {
                format!("Không gửi được tín hiệu tới exec {exec_id} trong {vm}: {error}")
            })
    }

    /// Chạy `argv` trong PTY của phiên `session_id`: cwd `/agents/<sid>/work`,
    /// HOME/TMPDIR của phiên, quyền root, vào cgroup của phiên (như
    /// [`Self::spawn_in_session`] nhưng có PTY). Dùng cho `vm/terminal_open`.
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn_in_session_pty(
        &self,
        vm: &str,
        session_id: &str,
        argv: &[String],
        env: &[(String, String)],
        rows: u16,
        cols: u16,
        tag: Option<String>,
    ) -> Result<ExecHandle, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if rows == 0 || cols == 0 {
            return Err("kích thước terminal không hợp lệ".to_string());
        }
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let command = session_spawn_command(session_id, argv)?;
        let env = session_spawn_env(session_id, env)?;
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command,
            cwd: format!("/agents/{session_id}/work"),
            env,
            stdin: true,
            pty: Some(PtySize { rows, cols }),
            timeout_ms: None,
            tag: Some(tag.unwrap_or_else(|| format!("agent-vm-terminal:{session_id}"))),
        };
        self.guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)
    }

    /// Đổi kích thước PTY của một exec trong AgentVm.
    pub async fn resize_pty(
        &self,
        vm: &str,
        exec_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        if rows == 0 || cols == 0 {
            return Err("kích thước terminal không hợp lệ".to_string());
        }
        self.guestd
            .resize(vm, exec_id, rows, cols)
            .await
            .map_err(|error| format!("Không đổi kích thước PTY {exec_id} trong {vm}: {error}"))
    }

    /// Liệt kê tiến trình trong cgroup của phiên `session_id`
    /// (`/sys/fs/cgroup/windagent/<sid>/cgroup.procs` + `/proc`).
    pub async fn probe_session_processes(
        &self,
        vm: &str,
        session_id: &str,
    ) -> Result<Vec<VmProcess>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Ok(Vec::new());
        }
        let script = session_processes_script(session_id)?;
        let output = self
            .run_guest_command_capped(vm, &script, AGENT_CMD_TIMEOUT, 512 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được tiến trình phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(parse_cgroup_processes(&text))
    }

    /// Đuôi nhật ký `guest-runtime` của phiên (`/agents/<sid>/journal`).
    pub async fn journal_tail(
        &self,
        vm: &str,
        session_id: &str,
        tail_lines: usize,
    ) -> Result<Vec<String>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Ok(Vec::new());
        }
        let lines = tail_lines.clamp(1, 5000);
        let sid = shell_quote(session_id);
        let script = format!(
            "export LC_ALL=C
for f in /agents/{sid}/journal/rpc_events.jsonl /agents/{sid}/journal/{sid}.jsonl; do
  if [ -r \"$f\" ]; then
    echo \"@@FILE $f\"
    tail -n {lines} \"$f\" 2>/dev/null || true
  fi
done
"
        );
        let output = self
            .run_guest_command_capped(vm, &script, Duration::from_secs(30), 512 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được nhật ký phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_string)
            .collect())
    }

    /// Đuôi console OpenVMM của AgentVm (dùng cho `vm/console`).
    pub async fn console_tail(&self, vm: &str, max_bytes: usize) -> Result<(String, bool), String> {
        validate_vm_name(vm)?;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || {
            manager
                .console_tail(&vm_name, max_bytes)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("tác vụ đọc console máy ảo dùng chung bị hủy: {error}"))?
    }

    /// Mức dùng/giới hạn cgroup hiện tại của phiên (`cpu.stat`, `memory.current`,
    /// `cpu.max`, `memory.max`); `None` khi máy ảo chưa chạy hoặc không có cgroup.
    pub async fn session_usage(
        &self,
        vm: &str,
        session_id: &str,
    ) -> Result<Option<VmSessionResourceUsage>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Ok(None);
        }
        let script = session_usage_script(session_id)?;
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        if output.exit_code != Some(0) {
            return Ok(None);
        }
        Ok(parse_session_usage(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }

    /// Đặt giới hạn CPU/RAM theo phiên qua cgroup (`cpu.max`, `memory.max`);
    /// `Some(0)` nghĩa là bỏ giới hạn (`max`).
    pub async fn set_session_limits(
        &self,
        vm: &str,
        session_id: &str,
        cpu_percent: Option<u64>,
        memory_mib: Option<u64>,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if cpu_percent.is_none() && memory_mib.is_none() {
            return Ok(());
        }
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let script = session_limits_script(session_id, cpu_percent, memory_mib)?;
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đặt được giới hạn tài nguyên phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Đọc tệp tương đối trong `/agents/<sid>/work` (tối đa 1 MiB) cho `vm/diff`.
    pub async fn read_session_file(
        &self,
        vm: &str,
        session_id: &str,
        rel: &str,
    ) -> Result<SessionFileContent, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !valid_guest_rel_path(rel) {
            return Ok(SessionFileContent::Missing);
        }
        if !self.guestd.status(vm).connected {
            return Ok(SessionFileContent::Missing);
        }
        let path = shell_quote(&format!("/agents/{session_id}/work/{rel}"));
        let script = format!(
            "export LC_ALL=C
f={path}
if [ ! -e \"$f\" ] && [ ! -L \"$f\" ]; then echo '@@MISSING'; exit 0; fi
if [ -L \"$f\" ] || [ ! -f \"$f\" ]; then echo '@@MISSING'; exit 0; fi
sz=$(stat -c %s \"$f\" 2>/dev/null || echo 0)
if [ \"$sz\" -gt 1048576 ]; then echo '@@TOOLARGE'; exit 0; fi
echo '@@DATA'
base64 \"$f\" 2>/dev/null | tr -d '\\n'
"
        );
        let output = self
            .run_guest_command_capped(vm, &script, Duration::from_secs(30), 2 * 1024 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được tệp {rel} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let trimmed = text.trim();
        if trimmed == "@@MISSING" {
            return Ok(SessionFileContent::Missing);
        }
        if trimmed == "@@TOOLARGE" {
            return Ok(SessionFileContent::TooLarge);
        }
        let Some(encoded) = trimmed.strip_prefix("@@DATA") else {
            return Ok(SessionFileContent::Missing);
        };
        let bytes = decode_base64(encoded.trim()).map_err(|error| {
            format!("Dữ liệu tệp {rel} từ máy ảo dùng chung {vm} lỗi base64: {error}")
        })?;
        Ok(SessionFileContent::Data(bytes))
    }

    /// Quét thư mục `/agents/<sid>` không còn phiên host tương ứng; `apply`
    /// thì kill tiến trình còn sót và xóa thư mục qua [`Self::detach_session`].
    pub async fn find_shared_orphans(
        &self,
        vm: &str,
        live_session_ids: &HashSet<String>,
        protected_prefixes: &[String],
        apply: bool,
    ) -> Result<Vec<SharedOrphan>, String> {
        validate_vm_name(vm)?;
        if !self.guestd.status(vm).connected {
            return Ok(Vec::new());
        }
        let output = self
            .run_guest_command_capped(vm, &orphan_dirs_script(), AGENT_CMD_TIMEOUT, 512 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không quét được thư mục phiên trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let listed = parse_shared_orphan_dirs(
            &String::from_utf8_lossy(&output.stdout),
            live_session_ids,
            protected_prefixes,
        );
        let mut orphans = Vec::new();
        for (session_id, bytes) in listed {
            let mut cleaned = false;
            if apply {
                self.detach_session(vm, &session_id, true).await?;
                cleaned = true;
            }
            orphans.push(SharedOrphan {
                path: format!("/agents/{session_id}"),
                session_id,
                bytes,
                cleaned,
            });
        }
        Ok(orphans)
    }

    /// Kill toàn bộ tiến trình của phiên `session_id` (cgroup.kill hoặc lặp
    /// `cgroup.procs`; fallback danh sách pid). Không ảnh hưởng phiên khác.
    pub async fn kill_session(&self, vm: &str, session_id: &str) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        self.kill_session_unlocked(vm, session_id).await
    }

    pub(super) async fn kill_session_unlocked(
        &self,
        vm: &str,
        session_id: &str,
    ) -> Result<(), String> {
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let script = kill_session_script(session_id)?;
        let output = self
            .run_guest_command(vm, &script, AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không kill được phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Gỡ một phiên khỏi AgentVm: kill tiến trình, xóa cgroup; nếu
    /// `remove_data` thì xóa luôn `/agents/<sid>`.
    pub async fn detach_session(
        &self,
        vm: &str,
        session_id: &str,
        remove_data: bool,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let connected = self.guestd.status(vm).connected;
        if !connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối; không gỡ được phiên {session_id}"
            ));
        }
        self.kill_session_unlocked(vm, session_id).await?;
        let script = detach_session_script(session_id, remove_data)?;
        let output = self
            .run_guest_command(vm, &script, AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không gỡ được phiên {session_id} khỏi máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        self.gui_waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        self.display.unregister_session(session_id).await;
        self.clear_disk_cache(vm);
        Ok(())
    }

    pub(super) async fn run_guest_command_checked(
        &self,
        vm: &str,
        command: &str,
        timeout: Duration,
    ) -> Result<GuestCommandOutput, Failure> {
        self.run_guest_command_capped_checked(vm, command, timeout, 64 * 1024)
            .await
    }

    pub(super) async fn run_guest_command(
        &self,
        vm: &str,
        command: &str,
        timeout: Duration,
    ) -> Result<GuestCommandOutput, String> {
        self.run_guest_command_capped(vm, command, timeout, 64 * 1024)
            .await
    }

    pub(super) async fn run_guest_command_capped(
        &self,
        vm: &str,
        command: &str,
        timeout: Duration,
        stdout_cap: usize,
    ) -> Result<GuestCommandOutput, String> {
        self.run_guest_command_capped_checked(vm, command, timeout, stdout_cap)
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn run_guest_command_capped_checked(
        &self,
        vm: &str,
        command: &str,
        timeout: Duration,
        stdout_cap: usize,
    ) -> Result<GuestCommandOutput, Failure> {
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command: command.to_string(),
            cwd: "/".to_string(),
            env: guestd_spawn_env(false),
            stdin: false,
            pty: None,
            timeout_ms: Some(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)),
            tag: Some("agent-vm".to_string()),
        };
        let mut handle = self
            .guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_failure)?;
        let collect = async {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            loop {
                match handle.next_event().await {
                    Some(ExecEvent::Output { stream, data, .. }) => match stream {
                        Stream::Stdout => push_capped(&mut stdout, &data, stdout_cap),
                        Stream::Stderr => push_capped(&mut stderr, &data, 64 * 1024),
                    },
                    Some(ExecEvent::Exit(exit)) => {
                        return Ok(GuestCommandOutput {
                            exit_code: exit.code,
                            stdout,
                            stderr,
                        });
                    }
                    Some(ExecEvent::Lost { reason }) => {
                        return Err(Failure::new(
                            ErrorCode::Internal,
                            format!(
                                "Mất kết nối daemon guest khi chạy lệnh trong máy ảo dùng chung {vm}: {reason}"
                            ),
                        ));
                    }
                    None => {
                        return Err(Failure::new(
                            ErrorCode::Internal,
                            format!(
                                "Mất kết nối daemon guest khi chạy lệnh trong máy ảo dùng chung {vm}"
                            ),
                        ));
                    }
                }
            }
        };
        tokio::time::timeout(timeout + Duration::from_secs(5), collect)
            .await
            .map_err(|_| {
                Failure::new(
                    ErrorCode::Internal,
                    format!(
                        "Lệnh trong máy ảo dùng chung {vm} quá hạn {} giây",
                        timeout.as_secs()
                    ),
                )
            })?
    }
}
