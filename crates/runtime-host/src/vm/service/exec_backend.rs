use super::*;

/// Backend thực thi của một phiên: boot/gắn lại lười qua dịch vụ rồi chạy
/// lệnh bằng `windagent-vm` trong guest.
pub(super) struct VmSessionExec {
    pub(super) service: Arc<VmService>,
    pub(super) session_id: String,
    pub(super) workspace: Arc<windagent_workspace::Workspace>,
    /// Đặc tả lúc gắn (dùng khi chưa có bản ghi vm.json nào).
    pub(super) spec: VmSpec,
}

impl VmExec for VmSessionExec {
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
        Box::pin(async move {
            // M3: VM bị kill do quota → báo rõ nguyên nhân, không tự boot lại.
            if let Some(notice) = self.service.notice(&self.session_id).await {
                return Err(notice);
            }
            // R2-3: khóa theo VM bao trọn ensure → sync_before → exec →
            // sync_after. Sub-agent dùng chung VmExec này nên các exec song
            // song (tối đa 3) được tuần tự hóa — đồng bộ của B không xóa tệp
            // A vừa tạo trong /tmp/work. Hệ quả: lệnh trong một VM chạy tuần tự.
            let lock = self.service.vm_lock(&self.session_id).await;
            let _guard = lock.lock().await;
            self.service
                .ensure_running(&self.session_id, self.workspace.root(), &self.spec)
                .await?;
            self.service.start_autoscale_watch(&self.session_id).await;
            // Nhập sau exec gắn changeset vào đúng lượt và lệnh gọi công cụ.
            let origin = ImportOrigin {
                turn_id: request.turn_id.clone(),
                tool_call_id: request.tool_call_id.clone(),
            };
            if self.service.guestd_connected(&self.session_id) {
                return self.exec_guestd_path(request, cancel, origin, _guard).await;
            }
            // Fast path (P3.1): chỉ đồng bộ hai chiều quanh exec khi host
            // đã đổi (revision lệch mốc đã khớp), quyết định bắt buộc toàn
            // phần, hoặc chưa từng khớp. Lệnh không đổi gì trên host và
            // guest chạy đúng một exec kèm scan envelope; lệch revision
            // vẫn đẩy đầy đủ như H2.
            let cfg = SyncConfig::from_env();
            let mut sync = self.service.sync_state_snapshot(&self.session_id).await;
            let host_rev_at_start = self.workspace.revision();
            let has_conflicts = if cfg.fast_path {
                let manager = Arc::clone(&self.service.manager);
                let sid = self.session_id.clone();
                tokio::task::spawn_blocking(move || manager.manifest_conflicts(&sid))
                    .await
                    .map(|conflicts| !conflicts.is_empty())
                    .unwrap_or(true)
            } else {
                false
            };
            let decision = decide_sync(&sync, Instant::now(), &cfg, false, has_conflicts);
            let push = needs_push(&sync, host_rev_at_start, decision)
                || !cfg.fast_path
                || decision == SyncDecision::Full;
            if push {
                self.service
                    .sync_before_exec(&self.session_id, self.workspace.root())
                    .await?;
                sync.host_rev = self.workspace.revision();
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.service.store_sync_state(&self.session_id, sync).await;
            }
            // Chỉ quét khi không vừa đẩy (listing trong guest chưa gồm các
            // tệp vừa đẩy) và quyết định là Fast.
            let scan_id = if cfg.fast_path && decision == SyncDecision::Fast && !push {
                Some(self.service.next_scan_id())
            } else {
                None
            };
            let job = LegacyExecJob {
                service: Arc::clone(&self.service),
                manager: Arc::clone(&self.service.manager),
                owner_session_id: self.session_id.clone(),
                caller_session_id: request.session_id,
                tool_call_id: Some(request.tool_call_id),
                progress: request.progress,
                sid: self.session_id.clone(),
                cwd_guest: self.guest_cwd(&request.cwd_host),
                command: request.command,
                timeout: request.timeout,
                cancel,
                scan_for_exec: scan_id.clone(),
            };
            let result = tokio::task::spawn_blocking(move || run_legacy_exec_blocking(job))
                .await
                .map_err(|e| format!("tác vụ exec VM bị hủy: {e}"))
                .and_then(|r| r);
            let bad_outcome = match &result {
                Ok(outcome) => outcome.timed_out || outcome.cancelled || outcome.rejected,
                Err(_) => true,
            };
            // Nhập sau exec: đường nhanh chỉ khi scan complete; timeout/
            // hủy/bị từ chối/lỗi exec hoặc thiếu danh sách đều về đường
            // toàn phần ngay trong exec này (không chờ lượt sau).
            let sync_note = self
                .legacy_post_exec(&origin, scan_id, bad_outcome, &mut sync)
                .await;
            let outcome = result.map_err(|error| match &sync_note {
                Some(note) => format!("{error}\n{note}"),
                None => error,
            })?;
            Ok(VmExecOutcome {
                sync_note,
                exit_code: outcome.exit_code,
                stdout: outcome.stdout,
                stderr: outcome.stderr,
                truncated: outcome.truncated,
                timed_out: outcome.timed_out,
                cancelled: outcome.cancelled,
                user_cancelled: outcome.user_cancelled,
                rejected: outcome.rejected,
                duration: outcome.duration,
            })
        })
    }

    fn guest_cwd(&self, cwd_host: &Path) -> String {
        match cwd_host.strip_prefix(self.workspace.display_root()) {
            Ok(rel) if rel.as_os_str().is_empty() => "/tmp/work".to_string(),
            Ok(rel) => {
                let joined = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                format!("/tmp/work/{joined}")
            }
            Err(_) => "/tmp/work".to_string(),
        }
    }
}

impl VmSessionExec {
    async fn exec_guestd_path<'s, 'g>(
        &'s self,
        request: VmExecRequest,
        cancel: CancellationToken,
        origin: ImportOrigin,
        guard: tokio::sync::MutexGuard<'g, ()>,
    ) -> Result<VmExecOutcome, String> {
        // H2: đồng bộ hai chiều quanh MỖI exec để guest thấy sửa đổi
        // mới nhất từ công cụ tệp; guestd đồng bộ tăng dần nên không
        // cần fast path của nvx exec.
        self.service
            .sync_before_exec(&self.session_id, self.workspace.root())
            .await?;
        // Khóa VM chỉ quanh đồng bộ; exec guestd chạy nhiều lệnh
        // đồng thời được trên cùng phiên.
        drop(guard);
        let service = Arc::clone(&self.service);
        let caller_session_id = request.session_id;
        let tool_call_id = request.tool_call_id;
        let call_id = tool_call_id.as_str().to_string();
        let cwd_guest = self.guest_cwd(&request.cwd_host);
        let command = request.command;
        let timeout = request.timeout;
        let progress = request.progress;
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let spawn = SpawnRequest {
            // request_id phải mới cho mỗi lần spawn (khóa idempotency
            // của guestd); tool_call_id chỉ là tag/hiển thị.
            request_id: new_guestd_request_id(),
            command: command.clone(),
            cwd: cwd_guest.clone(),
            // GUI theo bản ghi VM (đúng cả sau khi host khởi động lại);
            // chưa có bản ghi thì theo đặc tả lúc gắn.
            env: guestd_spawn_env(
                self.service
                    .manager
                    .record(&self.session_id)
                    .ok()
                    .flatten()
                    .map_or(self.spec.gui, |record| record.spec.gui),
            ),
            stdin: true,
            pty: None,
            timeout_ms: Some(timeout_ms),
            tag: Some(call_id),
        };
        let (_exec_id, receiver, registration) = service.exec_registry.register(NewExec {
            owner_session_id: self.session_id.clone(),
            session_id: caller_session_id,
            tool_call_id: Some(tool_call_id),
            command,
            cwd_guest,
            started_ms: now_epoch_ms(),
            guestd: true,
        });
        let result = service
            .exec_via_guestd(
                &self.session_id,
                spawn,
                timeout,
                progress,
                cancel,
                Some(receiver),
            )
            .await;
        drop(registration);
        // Sau exec: guest → `work\` rồi nhập về workspace ngay trong
        // lượt để công cụ tệp phía host thấy thay đổi của guest.
        let lock = service.vm_lock(&self.session_id).await;
        let guard = lock.lock().await;
        let import_started = Instant::now();
        let imported = match service.sync_after_exec(&self.session_id).await {
            Ok(()) => {
                service
                    .import_locked(&self.session_id, &self.workspace, Some(&origin))
                    .await
            }
            Err(error) => Err(error),
        };
        service.record_import(
            &self.session_id,
            VmSyncTrigger::Exec,
            &imported,
            import_started.elapsed(),
        );
        drop(guard);
        attach_sync_note(result, import_sync_note(imported))
    }

    async fn legacy_post_exec(
        &self,
        origin: &ImportOrigin,
        scan_id: Option<String>,
        bad_outcome: bool,
        sync: &mut SyncState,
    ) -> Option<String> {
        let mut did_full_post = false;
        let import_started = Instant::now();
        let imported = if bad_outcome {
            did_full_post = true;
            match self.service.sync_after_exec(&self.session_id).await {
                Ok(()) => {
                    self.service
                        .import_locked(&self.session_id, &self.workspace, Some(origin))
                        .await
                }
                Err(error) => Err(error),
            }
        } else if let Some(scan_id) = scan_id.clone() {
            let manager = Arc::clone(&self.service.manager);
            let sid = self.session_id.clone();
            let changes = tokio::task::spawn_blocking(move || {
                let paths = manager.paths(&sid).ok()?;
                Some(windagent_vm::manifest::read_guest_changes(
                    &paths.work_dir(),
                    &scan_id,
                ))
            })
            .await
            .ok()
            .flatten();
            match changes {
                Some(changes) if changes.complete && changes.is_empty() => Ok(ImportReport {
                    copied: 0,
                    deleted: 0,
                    conflicts: Vec::new(),
                    reasons: Default::default(),
                }),
                Some(changes) if changes.complete => {
                    self.service
                        .import_locked_paths(
                            &self.session_id,
                            &self.workspace,
                            Some(origin),
                            &changes,
                        )
                        .await
                }
                _ => {
                    did_full_post = true;
                    match self.service.sync_after_exec(&self.session_id).await {
                        Ok(()) => {
                            self.service
                                .import_locked(&self.session_id, &self.workspace, Some(origin))
                                .await
                        }
                        Err(error) => Err(error),
                    }
                }
            }
        } else {
            did_full_post = true;
            match self.service.sync_after_exec(&self.session_id).await {
                Ok(()) => {
                    self.service
                        .import_locked(&self.session_id, &self.workspace, Some(origin))
                        .await
                }
                Err(error) => Err(error),
            }
        };
        self.service.record_import(
            &self.session_id,
            VmSyncTrigger::Exec,
            &imported,
            import_started.elapsed(),
        );
        // Cập nhật mốc đồng bộ: nhập thành công làm host/guest khớp ở
        // revision hiện tại (commit nhập cũng bump revision); còn
        // xung đột hoặc lỗi nhập thì ép toàn phần ở exec kế tiếp.
        match &imported {
            Ok(report) => {
                if did_full_post {
                    sync.execs = 0;
                    sync.last_full = Instant::now();
                } else {
                    sync.execs = sync.execs.saturating_add(1);
                }
                sync.force_full = !report.conflicts.is_empty();
                sync.host_rev = self.workspace.revision();
            }
            Err(_) => {
                sync.force_full = true;
            }
        }
        if bad_outcome {
            sync.force_full = true;
        }
        self.service.store_sync_state(&self.session_id, *sync).await;
        import_sync_note(imported)
    }
}

struct LegacyExecJob {
    service: Arc<VmService>,
    manager: Arc<VmManager>,
    owner_session_id: String,
    caller_session_id: SessionId,
    tool_call_id: Option<ToolCallId>,
    progress: Option<tokio::sync::mpsc::Sender<OutputPreview>>,
    sid: String,
    cwd_guest: String,
    command: String,
    timeout: Duration,
    cancel: CancellationToken,
    scan_for_exec: Option<String>,
}

fn run_legacy_exec_blocking(job: LegacyExecJob) -> Result<windagent_vm::ExecOutcome, String> {
    let LegacyExecJob {
        service,
        manager,
        owner_session_id,
        caller_session_id,
        tool_call_id,
        progress,
        sid,
        cwd_guest,
        command,
        timeout,
        cancel,
        scan_for_exec,
    } = job;
    // A2: đăng ký exec đang chạy; `_registration` là RAII nên gỡ
    // trên mọi đường thoát, kể cả panic.
    let (_exec_id, mut receiver, _registration) = service.exec_registry.register(NewExec {
        owner_session_id,
        session_id: caller_session_id,
        tool_call_id,
        command: command.clone(),
        cwd_guest: cwd_guest.clone(),
        started_ms: now_epoch_ms(),
        guestd: false,
    });
    let cancel2 = cancel.clone();
    let cancelled = || cancel2.is_cancelled();
    let live = RefCell::new(LiveTail::new(Instant::now()));
    let replies: RefCell<HashMap<u64, PendingReply>> = RefCell::new(HashMap::new());
    let mut next_control_id = 0u64;
    let mut on_output = |_stderr: bool, chunk: &[u8]| {
        live.borrow_mut().push(chunk);
    };
    let mut on_tick = || {
        if let Some(preview) = live.borrow_mut().tick(Instant::now())
            && let Some(tx) = &progress
        {
            let _ = tx.try_send(preview);
        }
    };
    let mut poll_control = || -> Option<(u64, ExecCommand)> {
        match receiver.try_recv() {
            Ok(ExecRequest::Cancel { reply }) => {
                next_control_id += 1;
                let id = next_control_id;
                replies.borrow_mut().insert(id, PendingReply::Cancel(reply));
                Some((id, ExecCommand::Cancel))
            }
            Ok(ExecRequest::Stdin {
                data,
                close,
                deadline,
                reply,
            }) => {
                next_control_id += 1;
                let id = next_control_id;
                replies.borrow_mut().insert(id, PendingReply::Stdin(reply));
                Some((
                    id,
                    ExecCommand::Stdin {
                        data,
                        close,
                        deadline,
                    },
                ))
            }
            Ok(ExecRequest::Resources {
                online_cpus,
                memory,
                deadline,
                reply,
            }) => {
                next_control_id += 1;
                let id = next_control_id;
                replies
                    .borrow_mut()
                    .insert(id, PendingReply::Resources(reply));
                Some((
                    id,
                    ExecCommand::Resources {
                        online_cpus,
                        memory,
                        deadline,
                    },
                ))
            }
            Ok(ExecRequest::Service {
                request,
                deadline,
                reply,
            }) => {
                next_control_id += 1;
                let id = next_control_id;
                replies
                    .borrow_mut()
                    .insert(id, PendingReply::Service(reply));
                Some((id, ExecCommand::Service { request, deadline }))
            }
            Err(_) => None,
        }
    };
    let mut on_control_result = |id: u64, result: ExecCommandResult| {
        let pending = replies.borrow_mut().remove(&id);
        match (pending, result) {
            (Some(PendingReply::Cancel(reply)), ExecCommandResult::Cancel { cancelled }) => {
                let _ = reply.send(cancelled);
            }
            (Some(PendingReply::Stdin(reply)), ExecCommandResult::Stdin { result }) => {
                let _ = reply.send(result);
            }
            (Some(PendingReply::Resources(reply)), ExecCommandResult::Resources { result }) => {
                let _ = reply.send(result);
            }
            (Some(PendingReply::Service(reply)), ExecCommandResult::Service { result }) => {
                let _ = reply.send(result);
            }
            _ => {}
        }
    };
    let mut hooks = ExecHooks {
        cancelled: &cancelled,
        on_output: &mut on_output,
        on_tick: &mut on_tick,
        poll_control: &mut poll_control,
        on_control_result: &mut on_control_result,
    };
    match &scan_for_exec {
        Some(id) => manager.exec_with_scan(&sid, &command, &cwd_guest, timeout, &mut hooks, id),
        None => manager.exec_with(&sid, &command, &cwd_guest, timeout, &mut hooks),
    }
    .map_err(|e| e.to_string())
}
