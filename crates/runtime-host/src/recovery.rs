//! What the host repairs after it starts, and how it closes.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use serde_json::json;
use tokio::sync::mpsc;
use windagent_disk::{ProfileRoot, Sha256Hex};
use windagent_session_store::index::{IndexReader, IndexWriter, needs_rebuild, rebuild};
use windagent_session_store::retention;
use windagent_workspace::changeset::cleanup_terminal_journals;
use windagent_workspace_api::StorageMode;

use crate::base::events::{IndexRebuild, Notice, NoticeLevel, RecoveryProgress};
use crate::state::{HostState, RecoveryView};
use crate::{base::index::IndexAccess, models::test_credentials_enabled, sessions::SessionActor};

/// Period before terminal journals are deleted (F2 note: 7 days).
pub const JOURNAL_RETENTION_DAYS: u64 = 7;

/// Marker written at the start of a graceful shutdown and removed once the
/// index projection has been flushed and checkpointed. A leftover marker
/// forces an index rebuild from the session logs on the next start.
pub(crate) fn shutdown_marker_path(index_path: &std::path::Path) -> std::path::PathBuf {
    index_path.with_file_name("shutdown-pending")
}

#[cfg(debug_assertions)]
pub(crate) fn test_index_delay_ms() -> Option<u64> {
    std::env::var("WINDAGENT_TEST_INDEX_DELAY_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
}

impl HostState {
    pub(crate) fn set_recovery(&self, phase: &str, done: u64, total: u64) {
        if let Ok(mut view) = self.recovery.write() {
            *view = RecoveryView {
                phase: phase.to_string(),
                done,
                total,
            };
        }
    }

    pub async fn wait_journals(&self) {
        // Recovery only starts on `initialize`. Without it there is nothing to
        // wait for, so don't stall the caller until the timeout.
        if !self.recovery_started.load(Ordering::SeqCst) {
            return;
        }
        let mut receiver = self.journals_ready.subscribe();
        if *receiver.borrow() {
            return;
        }
        let wait = async {
            while !*receiver.borrow() {
                if receiver.changed().await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            () = self.shutdown.cancelled() => {}
            _ = tokio::time::timeout(Duration::from_secs(120), wait) => {}
        }
    }

    /// Starts the one startup recovery pass. Idempotent.
    pub fn start_recovery(self: &Arc<Self>) {
        if self
            .recovery_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let state = Arc::clone(self);
        tokio::spawn(async move { state.run_recovery().await });
    }

    pub(crate) async fn notify_recovery(&self, phase: &str, done: u64, total: u64) {
        self.set_recovery(phase, done, total);
        self.events
            .emit(RecoveryProgress {
                phase: phase.to_string(),
                done,
                total,
            })
            .await;
    }

    /// Tells the user about a failure that recovery cannot get past.
    async fn report_failure(&self, message: &str) {
        self.events
            .emit(Notice {
                level: NoticeLevel::Error,
                message: message.to_owned(),
            })
            .await;
    }

    pub(crate) async fn run_recovery(self: Arc<Self>) {
        self.log.log("recovery_started", json!({}));
        // (a) ChangeSet journals before any workspace request.
        self.notify_recovery("journals", 0, 0).await;
        let profile_root = self.profile_root.clone();
        let report =
            tokio::task::spawn_blocking(move || windagent_workspace::recover_all(&profile_root))
                .await;
        match report {
            Ok(Ok(report)) => {
                if !report.errors.is_empty() {
                    self.log.log(
                        "recovery_journal_errors",
                        json!({ "errors": report.errors }),
                    );
                }
                self.notify_recovery("journals", report.journals, report.journals)
                    .await;
            }
            Ok(Err(error)) => {
                self.log.log(
                    "recovery_journals_failed",
                    json!({ "error": error.to_string() }),
                );
                self.report_failure(
                    "Không khôi phục được nhật ký thay đổi; hãy kiểm tra dung lượng đĩa rồi khởi động lại.",
                )
                .await;
            }
            Err(error) => {
                self.log.log(
                    "recovery_journals_failed",
                    json!({ "error": error.to_string() }),
                );
                self.report_failure(
                    "Không khôi phục được nhật ký thay đổi; hãy kiểm tra dung lượng đĩa rồi khởi động lại.",
                )
                .await;
            }
        }
        let profile_root = self.profile_root.clone();
        let _ = tokio::task::spawn_blocking(move || {
            cleanup_terminal_journals(&profile_root, JOURNAL_RETENTION_DAYS)
        })
        .await;
        self.journals_ready.send_replace(true);

        // (b) index check and background rebuild.
        #[cfg(debug_assertions)]
        if let Some(delay_ms) = test_index_delay_ms() {
            self.index.set_state("rebuilding", 0);
            self.events
                .emit(IndexRebuild {
                    ready: false,
                    percent: 0,
                })
                .await;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        let index_path = self.profile_root.index_path();
        let dirty_marker = shutdown_marker_path(&index_path);
        let needs = dirty_marker.exists() || needs_rebuild(&index_path).unwrap_or(true);
        let log_dirs = self.log_dirs();
        if needs {
            self.index.set_state("rebuilding", 0);
            self.events
                .emit(IndexRebuild {
                    ready: false,
                    percent: 0,
                })
                .await;
            let (progress_tx, mut progress_rx) =
                mpsc::unbounded_channel::<windagent_session_store::index::RebuildProgress>();
            let forward_state = Arc::clone(&self);
            let forward = tokio::spawn(async move {
                while let Some(progress) = progress_rx.recv().await {
                    let percent = if progress.total == 0 {
                        0
                    } else {
                        progress
                            .done
                            .saturating_mul(100)
                            .checked_div(progress.total)
                            .unwrap_or(0)
                            .min(100) as u64
                    };
                    forward_state.index.set_state("rebuilding", percent);
                    forward_state
                        .events
                        .emit(IndexRebuild {
                            ready: false,
                            percent,
                        })
                        .await;
                }
            });
            let rebuild_path = index_path.clone();
            let result = tokio::task::spawn_blocking(move || {
                let job = rebuild(&rebuild_path, &log_dirs, move |progress| {
                    let _ = progress_tx.send(progress);
                })?;
                job.wait()
            })
            .await;
            let _ = forward.await;
            match result {
                Ok(Ok(())) => match IndexWriter::open(&index_path) {
                    Ok(writer) => self.index.set_ready(Arc::new(IndexAccess {
                        writer: Arc::new(writer),
                        path: index_path.clone(),
                    })),
                    Err(error) => self.index.set_failed(error.to_string()),
                },
                Ok(Err(error)) => {
                    self.log.log(
                        "index_rebuild_failed",
                        json!({ "error": error.to_string() }),
                    );
                    self.index.set_failed(error.to_string());
                    self.report_failure(
                        "Không dựng lại được chỉ mục tìm kiếm; lịch sử và nội dung tìm kiếm có thể chưa sẵn sàng.",
                    )
                    .await;
                }
                Err(error) => {
                    self.log.log(
                        "index_rebuild_failed",
                        json!({ "error": error.to_string() }),
                    );
                    self.index.set_failed(error.to_string());
                    self.report_failure(
                        "Không dựng lại được chỉ mục tìm kiếm; lịch sử và nội dung tìm kiếm có thể chưa sẵn sàng.",
                    )
                    .await;
                }
            }
        } else if self.index.try_access().await.is_none() {
            match IndexWriter::open(&index_path) {
                Ok(writer) => self.index.set_ready(Arc::new(IndexAccess {
                    writer: Arc::new(writer),
                    path: index_path.clone(),
                })),
                Err(error) => self.index.set_failed(error.to_string()),
            }
        }
        if self.index.try_access().await.is_some() {
            // The index is ready and caught up (rebuilt if the previous
            // shutdown could not finish projecting); the marker is no longer
            // needed.
            let _ = std::fs::remove_file(&dirty_marker);
        }
        if let Some(access) = self.index.try_access().await {
            // A rebuild is a pure log projection; the workspace registry is
            // host metadata and must be restored afterwards.
            for record in self.records() {
                let info = windagent_session_store::WorkspaceInfo {
                    id: record.workspace_id.clone(),
                    root: record.root.clone(),
                    name: record.name.clone(),
                    storage_mode: record.storage_mode,
                    last_opened: record.last_opened,
                };
                if let Err(error) = access.writer.upsert_workspace(info) {
                    self.log.log(
                        "workspace_upsert_failed",
                        json!({ "error": error.to_string() }),
                    );
                }
            }
            let _ = access.writer.flush();
        }
        self.events
            .emit(IndexRebuild {
                ready: true,
                percent: 100,
            })
            .await;

        // (d) CAS garbage collection, pinned by unreviewed ChangeSets.
        self.collect_garbage().await;
        if !test_credentials_enabled() {
            let gateway = Arc::clone(&self.gateway);
            tokio::spawn(async move {
                let _ = gateway.refresh_openrouter_prices(false).await;
            });
        }
        self.notify_recovery("done", 0, 0).await;
        self.log.log("recovery_done", json!({}));
    }

    pub(crate) fn log_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.profile_root.sessions_dir()];
        for record in self.records() {
            if record.storage_mode == StorageMode::Workspace {
                dirs.push(ProfileRoot::workspace_local(Path::new(&record.root)).sessions_dir());
            }
        }
        dirs
    }

    pub(crate) async fn collect_garbage(&self) {
        let Some(index) = self.index.try_access().await else {
            return;
        };
        let path = index.path.clone();
        let objects = self.objects.clone();
        let pinned = tokio::task::spawn_blocking(move || {
            let reader = IndexReader::open(&path).ok()?;
            let mut pinned = HashSet::new();
            for workspace in reader.workspaces().ok()? {
                for changeset in reader.changesets_for_workspace(&workspace.id).ok()? {
                    if matches!(changeset.review_state.as_str(), "kept" | "reverted") {
                        continue;
                    }
                    for file in reader.changeset_files(&changeset.id).ok()? {
                        for hash in [file.pre_hash, file.post_hash].into_iter().flatten() {
                            if let Ok(hash) = Sha256Hex::parse(&hash) {
                                pinned.insert(hash);
                            }
                        }
                    }
                }
            }
            Some(pinned)
        })
        .await
        .ok()
        .flatten();
        let Some(pinned) = pinned else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            retention::gc(
                &objects,
                &pinned,
                retention::DEFAULT_MAX_AGE_DAYS,
                retention::DEFAULT_MAX_BYTES,
            )
        })
        .await;
    }

    /// Cancels running turns, flushes logs and audit and checkpoints SQLite.
    pub async fn shutdown(&self) {
        self.log.log("shutdown_started", json!({}));
        // Mark the index as possibly behind the logs for the duration of the
        // shutdown. If this process exits before the projection below is
        // committed (deadline, crash or kill), the next start rebuilds the
        // index from the flushed session logs instead of serving a stale
        // projection that misses sessions created just before exit.
        let dirty_marker = shutdown_marker_path(&self.profile_root.index_path());
        if let Some(parent) = dirty_marker.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&dirty_marker, b"shutdown");
        self.shutdown.cancel();
        self.orchestration_tokens.clear();
        self.triggers.stop().await;
        self.assistant.hang_up().await;
        self.loopback.shutdown_all();
        let sessions: Vec<Arc<SessionActor>> = self
            .sessions
            .read()
            .map(|sessions| sessions.values().cloned().collect())
            .unwrap_or_default();
        // G7 P5: ngắt proxy máy ảo dùng chung mà KHÔNG dừng lượt đang chạy trong guest.
        let _ = tokio::time::timeout(Duration::from_millis(1000), self.vm_sessions.stop_workers())
            .await;
        let mut shared_ids = HashSet::new();
        for session in &sessions {
            if self.vm_sessions.is_loaded(session.session.id()).await {
                shared_ids.insert(session.session.id().clone());
            }
        }
        self.vm_sessions.detach_all_host_only().await;
        let mut cancels = Vec::new();
        for session in &sessions {
            if !shared_ids.contains(session.session.id()) {
                cancels.push(session.interrupt_running());
            }
        }
        // DES-G3-002: turns get up to ~1.8 s to stop (killing child process
        // trees included) so they finish as interrupted; the rest of the 2 s
        // budget flushes logs. The bridge waits 3 s before killing the host.
        // SessionEnd hooks run concurrently with the turn-cancellation wait
        // (DES-G5-109) so both timeouts fit inside the 2 s budget and the
        // log/audit flushes below still run.
        let session_ends: Vec<_> = sessions
            .iter()
            .map(|session| session.session.fire_session_end_hook())
            .collect();
        let (turns, hooks) = tokio::join!(
            tokio::time::timeout(
                Duration::from_millis(1800),
                futures_util::future::join_all(cancels),
            ),
            tokio::time::timeout(
                Duration::from_millis(1200),
                futures_util::future::join_all(session_ends),
            ),
        );
        let _ = turns;
        let _ = hooks;
        // Durability first, before the best-effort cleanups below (terminal
        // teardown, VM/browser/LSP/MCP shutdown...) that can consume the rest
        // of the shutdown deadline: flush every session log (the source of
        // truth) and project the new events into the index. Wait briefly when
        // the index is still pending/rebuilding (startup rebuild) so a session
        // created during that window is not lost on restart.
        let flushes: Vec<_> = sessions.iter().map(|session| session.flush()).collect();
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            futures_util::future::join_all(flushes),
        )
        .await;
        let index_deadline = tokio::time::Instant::now() + Duration::from_millis(700);
        let mut index_ok = false;
        if let Ok(Ok(access)) = tokio::time::timeout_at(index_deadline, self.index.access()).await {
            let mut projected = true;
            for session in &sessions {
                let remaining =
                    index_deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    projected = false;
                    break;
                }
                if !tokio::time::timeout(remaining, session.index_now())
                    .await
                    .unwrap_or(false)
                {
                    projected = false;
                    break;
                }
            }
            if projected && access.writer.flush().is_ok() && access.writer.checkpoint().is_ok() {
                index_ok = true;
            }
        }
        // Terminal PTY của mọi phiên phải được đóng trước khi host thoát (tổng
        // hạn ngắn, best-effort; terminal sót trong guest sẽ bị dọn khi nối lại).
        let _ = tokio::time::timeout(
            Duration::from_millis(1000),
            self.vm.close_all_terminals_all_sessions(),
        )
        .await;
        // Nhả cổng listener guestd + cầu gateway của AgentVm mà không dừng OpenVMM.
        let _ = tokio::time::timeout(
            Duration::from_millis(1000),
            self.vm.agent_vm().disconnect_all(),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_millis(500), self.browser.shutdown()).await;
        self.lsp.shutdown().await;
        let _ =
            tokio::time::timeout(Duration::from_millis(500), self.extension.mcp().shutdown()).await;
        let _ =
            tokio::time::timeout(Duration::from_millis(500), self.checkpoints.shutdown_all()).await;
        self.supervisor.shutdown();
        let _ = tokio::time::timeout(Duration::from_millis(200), self.audit.flush()).await;
        if let Some(access) = self.index.try_access().await
            && index_ok
            && access.writer.flush().is_ok()
            && access.writer.checkpoint().is_ok()
        {
            // Only drop the marker once the whole shutdown completed and the
            // index projection was flushed and checkpointed; a deadline cut
            // before this point leaves the marker so the next start rebuilds.
            let _ = std::fs::remove_file(&dirty_marker);
        }
        self.log.log("shutdown_done", json!({}));
    }
}
