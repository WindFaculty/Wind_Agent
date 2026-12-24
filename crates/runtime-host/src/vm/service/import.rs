use super::*;

/// Thư mục/thân cây bị bỏ qua khi mirror workspace → `work\` (build nặng
/// nằm ở scratch phía guest; `.git` chỉ chép ở lần staged đầu tiên).
pub(super) const MIRROR_SKIP_DIRS: &[&str] =
    &["target", "node_modules", ".windagent", ".windagent-cache"];

/// Sao cây thư mục host → đích bằng cách không-đi-theo-symlink; bỏ qua
/// symlink/reparse và các thư mục nặng trong danh sách (trừ `.git` khi
/// `include_git` — staged lần đầu). Trả (số tệp, số byte).
pub fn mirror_tree(src: &Path, dst: &Path, include_git: bool) -> Result<(u64, u64), String> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut stack: Vec<PathBuf> = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rel = dir
            .strip_prefix(src)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        let target_dir = dst.join(&rel);
        std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
        let read = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in read {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                let skip = MIRROR_SKIP_DIRS.contains(&name.as_str())
                    || (!include_git && name == ".git")
                    || name == ".windagent-synced";
                if !skip {
                    stack.push(path);
                }
            } else if meta.is_file() {
                if name == ".windagent-synced" {
                    continue;
                }
                let dest = target_dir.join(&name);
                std::fs::copy(&path, &dest).map_err(|e| e.to_string())?;
                files += 1;
                bytes += meta.len();
            }
        }
    }
    Ok((files, bytes))
}

pub(super) fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Lượt và lệnh gọi công cụ mà một lần nhập sau exec thuộc về.
#[derive(Debug, Clone)]
pub(super) struct ImportOrigin {
    pub(super) turn_id: windagent_protocol::v3::TurnId,
    pub(super) tool_call_id: windagent_protocol::v3::ToolCallId,
}

/// Ghi chú đồng bộ cho model sau một lần nhập (None khi không có gì đổi).
pub(super) fn import_sync_note(imported: Result<ImportReport, String>) -> Option<String> {
    match imported {
        Ok(report) => report.sync_note(),
        Err(error) => {
            eprintln!("windagent-runtime-host: nhập thay đổi VM lỗi: {error}");
            Some(format!(
                "[windagent] VM sync: nhập thay đổi thất bại: {}",
                windagent_agent::tools::truncate_bytes(&error, 400).0
            ))
        }
    }
}

/// Gắn ghi chú đồng bộ vào kết quả exec (hoặc nối vào lỗi exec).
pub(super) fn attach_sync_note(
    result: Result<VmExecOutcome, String>,
    note: Option<String>,
) -> Result<VmExecOutcome, String> {
    match result {
        Ok(mut outcome) => {
            outcome.sync_note = note;
            Ok(outcome)
        }
        Err(error) => Err(match note {
            Some(note) => format!("{error}\n{note}"),
            None => error,
        }),
    }
}

#[derive(Debug)]
pub struct ImportReport {
    pub copied: u64,
    pub deleted: u64,
    pub conflicts: Vec<String>,
    pub reasons: std::collections::BTreeMap<String, String>,
}

impl ImportReport {
    pub(super) fn sync_note(&self) -> Option<String> {
        if self.copied == 0 && self.deleted == 0 && self.conflicts.is_empty() {
            return None;
        }
        let mut note = format!(
            "[windagent] VM sync: đã nhập {} tệp mới hoặc sửa, xóa {} tệp",
            self.copied, self.deleted
        );
        if let Some(path) = self.conflicts.first() {
            let reason = self
                .reasons
                .get(path)
                .map(String::as_str)
                .unwrap_or("host và guest cùng thay đổi");
            let detail = format!("{path} ({reason})");
            note.push_str(&format!(
                "; {} xung đột: {} — hãy đọc lại tệp",
                self.conflicts.len(),
                windagent_agent::tools::truncate_bytes(&detail, 400).0
            ));
        }
        Some(note)
    }
}

/// Mỗi op dùng draft riêng vì lỗi create/update/delete tiêu thụ cả draft.
/// Ghép các op hợp lệ để vẫn chỉ commit một lần, cùng phiên và nguồn.
pub(super) struct ImportDraft(Vec<windagent_workspace::ChangeSetDraft>);

impl ImportDraft {
    pub(super) fn build(self) -> Result<windagent_workspace::ChangeSet, String> {
        let mut drafts = self.0.into_iter();
        let mut changeset = drafts
            .next()
            .ok_or("không có thay đổi")?
            .build()
            .map_err(|e| e.to_string())?;
        for draft in drafts {
            changeset
                .ops
                .extend(draft.build().map_err(|e| e.to_string())?.ops);
        }
        Ok(changeset)
    }
}

/// Kết quả dựng changeset nhập VM (draft chưa commit + danh sách đã áp).
pub(super) struct ImportBuild {
    pub(super) draft: ImportDraft,
    pub(super) copied: Vec<String>,
    pub(super) deleted: Vec<String>,
    pub(super) conflicts: Vec<String>,
    pub(super) reasons: std::collections::BTreeMap<String, String>,
}

/// VersionToken hiện tại của một tệp workspace (qua read_text của workspace).
pub(super) fn token_of(
    workspace: &windagent_workspace::Workspace,
    rel: &str,
) -> Result<windagent_protocol::v3::VersionToken, String> {
    let resolved = windagent_workspace::resolve(workspace, rel, None).map_err(|e| e.to_string())?;
    match windagent_workspace::read_text(workspace, &resolved).map_err(|e| e.to_string())? {
        windagent_workspace::ReadResult::Text(read) => Ok(read.version),
        windagent_workspace::ReadResult::Binary(_) => Err("tệp đích nhị phân".into()),
    }
}

/// Kiểm tra từng tệp độc lập, giữ nguyên đường dẫn để giải quyết xung đột.
pub(super) fn build_import_draft(
    workspace: &Arc<windagent_workspace::Workspace>,
    sid_typed: windagent_protocol::v3::SessionId,
    work_dir: &Path,
    to_copy: &[String],
    to_delete: &[String],
    mut conflicts: Vec<String>,
) -> Result<ImportBuild, String> {
    use windagent_vm::manifest::IMPORT_MAX_FILE_BYTES;
    use windagent_workspace::{ChangeSetDraft, Edit};

    let work = work_dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", work_dir.display()))?;
    let mut drafts = Vec::new();
    let mut copied = Vec::new();
    let mut deleted = Vec::new();
    let mut reasons = std::collections::BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    let mut prepare = |rel: &str, delete: bool| -> Result<Option<ChangeSetDraft>, String> {
        if !safe_relative_path(rel) || !seen.insert(rel.to_lowercase()) {
            return Err("đường dẫn không hợp lệ hoặc trùng".into());
        }
        let local = rel.replace('/', std::path::MAIN_SEPARATOR_STR);
        let dest = workspace.root().join(&local);
        let token = match dest.symlink_metadata() {
            Ok(meta) => {
                if meta.is_symlink() || is_reparse(&meta) || !meta.is_file() {
                    return Err("đích không phải tệp thường".into());
                }
                if meta.len() > IMPORT_MAX_FILE_BYTES {
                    return Err("tệp đích vượt 16 MiB".into());
                }
                if cfg!(windows) && meta.permissions().readonly() {
                    return Err("tệp đích chỉ đọc".into());
                }
                Some(token_of(workspace, rel)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let draft = ChangeSetDraft::new(Arc::clone(workspace))
            .source(windagent_protocol::v3::ChangeSource::Agent)
            .session(Some(sid_typed.clone()));
        if delete {
            return token
                .map(|t| draft.delete(rel, &t))
                .transpose()
                .map_err(|e| e.to_string());
        }
        let src = work.join(local);
        let meta = src.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_symlink() || is_reparse(&meta) || !meta.is_file() {
            return Err("nguồn không phải tệp thường".into());
        }
        if meta.len() > IMPORT_MAX_FILE_BYTES {
            return Err("tệp nguồn vượt 16 MiB".into());
        }
        let bytes = std::fs::read(src).map_err(|e| e.to_string())?;
        if bytes.contains(&0) {
            return Err("tệp nhị phân (NUL)".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "tệp nhị phân hoặc không phải UTF-8")?;
        if token.is_none() {
            // Tệp mới trong thư mục guest vừa tạo: dựng thư mục cha trên host
            // trước, vì ChangeSet chỉ tạo tệp khi thư mục cha đã tồn tại.
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        match token {
            Some(token) => draft.update(rel, &token, Edit::Text(text)),
            None => draft.create(rel, text),
        }
        .map(Some)
        .map_err(|e| e.to_string())
    };
    for (paths, delete, applied) in [
        (to_copy, false, &mut copied),
        (to_delete, true, &mut deleted),
    ] {
        for rel in paths {
            match prepare(rel, delete) {
                Ok(Some(draft)) => {
                    drafts.push(draft);
                    applied.push(rel.clone());
                }
                Ok(None) => {}
                Err(reason) => {
                    conflicts.push(rel.clone());
                    reasons.insert(rel.clone(), format!("build_draft: {reason}"));
                }
            }
        }
    }
    Ok(ImportBuild {
        draft: ImportDraft(drafts),
        copied,
        deleted,
        conflicts,
        reasons,
    })
}

pub(super) fn safe_relative_path(name: &str) -> bool {
    !windagent_vm::manifest::excluded_from_import(name)
        && !name.contains(['\\', ':'])
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

impl VmService {
    /// Nhập thay đổi từ `work\` về workspace thật qua ChangeSet (M1): dựng
    /// changeset bằng `ChangeSetDraft` và `Workspace::commit` (journal +
    /// checkpoint + review/undo như các sửa đổi bằng công cụ tệp), ba chiều
    /// theo `import_plan`. Tệp binary/quá lớn không nhập được dạng text được
    /// tính là xung đột chứ không âm thầm bỏ qua.
    pub async fn import_from_work(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
    ) -> Result<ImportReport, String> {
        self.import_from_work_waiting(session_id, workspace, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    pub(super) async fn import_from_work_waiting(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        lock_wait: Duration,
    ) -> Result<ImportReport, String> {
        let started = Instant::now();
        let result = self
            .import_from_work_inner(session_id, workspace, lock_wait)
            .await;
        self.record_import(session_id, VmSyncTrigger::User, &result, started.elapsed());
        result
    }

    /// Ghi nhật ký đồng bộ cho một lần nhập `work\` → workspace.
    pub(super) fn record_import(
        &self,
        session_id: &str,
        trigger: VmSyncTrigger,
        result: &Result<ImportReport, String>,
        duration: Duration,
    ) {
        match result {
            Ok(report) => self.record_sync(
                session_id,
                VmSyncDirection::Import,
                trigger,
                report.copied,
                report.deleted,
                report.conflicts.clone(),
                duration,
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::Import,
                trigger,
                0,
                0,
                Vec::new(),
                duration,
                Some(error.clone()),
            ),
        }
    }

    pub(super) async fn import_from_work_inner(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        lock_wait: Duration,
    ) -> Result<ImportReport, String> {
        let _guard = self.lock_vm_waiting(session_id, lock_wait).await?;
        // Kéo guest → work không ghi mục VmToWork riêng: bên gọi ghi đúng một
        // mục `Import` cho cả lần nhập (lỗi kéo cũng thành lỗi của Import).
        if self.guestd_connected(session_id) {
            self.pull_guest_changes_guestd(session_id).await?;
        } else {
            let manager = Arc::clone(&self.manager);
            let sid = session_id.to_string();
            tokio::task::spawn_blocking(move || sync_guest_to_work_with_counts(&manager, &sid))
                .await
                .map_err(|e| format!("tác vụ đồng bộ từ VM bị hủy: {e}"))??;
        }
        self.import_locked(session_id, workspace, None).await
    }

    /// Bên gọi đã giữ khóa VM và đồng bộ guest → work thành công.
    pub(super) async fn import_locked(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        origin: Option<&ImportOrigin>,
    ) -> Result<ImportReport, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
            let paths = manager
                .paths(&sid)
                .map_err(|e| format!("import_plan: {e}"))?;
            let plan = manager
                .import_plan(&sid, &ws_root)
                .map_err(|e| format!("import_plan: {e}"))?;
            let work_dir = paths.work_dir();
            let mut built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )
            .map_err(|e| format!("build_draft: {e}"))?;
            built.reasons.extend(plan.conflict_reasons);
            Ok(built)
        })
        .await
        .map_err(|e| {
            format!("import_plan/build_draft: tác vụ dựng changeset nhập VM bị hủy: {e}")
        })??;
        self.finish_import(session_id, workspace, origin, built)
            .await
    }

    /// Như `import_locked` nhưng chỉ nhập các đường dẫn scan liệt kê
    /// (`import_plan_for`): envelope đã chép đúng các tệp đó về `work\`
    /// trong cùng exec nên không cần `sync_guest_to_work` nữa. Bên gọi đã
    /// giữ khóa VM.
    pub(super) async fn import_locked_paths(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        origin: Option<&ImportOrigin>,
        changes: &windagent_vm::manifest::GuestChanges,
    ) -> Result<ImportReport, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        let changes = changes.clone();
        let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
            let paths = manager
                .paths(&sid)
                .map_err(|e| format!("import_plan_for: {e}"))?;
            let plan = manager
                .import_plan_for(&sid, &ws_root, &changes)
                .map_err(|e| format!("import_plan_for: {e}"))?;
            let work_dir = paths.work_dir();
            let mut built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )
            .map_err(|e| format!("build_draft: {e}"))?;
            built.reasons.extend(plan.conflict_reasons);
            Ok(built)
        })
        .await
        .map_err(|e| {
            format!("import_plan_for/build_draft: tác vụ dựng changeset nhập VM bị hủy: {e}")
        })??;
        self.finish_import(session_id, workspace, origin, built)
            .await
    }

    /// Commit changeset đã dựng (nếu có op nào áp được), đánh dấu manifest
    /// và ghi xung đột — phần đuôi dùng chung của nhập toàn phần và nhập
    /// theo scan.
    pub(super) async fn finish_import(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        origin: Option<&ImportOrigin>,
        built: ImportBuild,
    ) -> Result<ImportReport, String> {
        let sid_for_mark = session_id.to_string();
        let ImportBuild {
            draft,
            copied,
            deleted,
            conflicts,
            reasons,
        } = built;
        if !copied.is_empty() || !deleted.is_empty() {
            let mut changeset = draft.build().map_err(|e| format!("build_draft: {e}"))?;
            if let Some(origin) = origin {
                changeset.turn_id = Some(origin.turn_id.clone());
                changeset.tool_call_id = Some(origin.tool_call_id.clone());
            }
            workspace
                .commit(changeset)
                .await
                .map_err(|e| format!("commit ({}): {e}", workspace.root().display()))?;
        }
        let manager2 = Arc::clone(&self.manager);
        let copied2 = copied.clone();
        let deleted2 = deleted.clone();
        let conflicts2 = conflicts.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            manager2
                .mark_imported(&sid_for_mark, &copied2, &deleted2)
                .map_err(|e| format!("mark_imported: {e}"))?;
            manager2
                .record_conflicts(&sid_for_mark, &conflicts2)
                .map_err(|e| format!("mark_imported/record_conflicts: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("mark_imported: tác vụ đánh dấu nhập VM bị hủy: {e}"))??;
        Ok(ImportReport {
            copied: copied.len() as u64,
            deleted: deleted.len() as u64,
            conflicts,
            reasons,
        })
    }

    /// Xuất thay đổi guest → `work\` theo yêu cầu người dùng, trả số mục
    /// thay đổi trong `work\` và ghi nhật ký đồng bộ (kể cả khi lỗi).
    pub async fn export_to_work(&self, session_id: &str) -> Result<u64, windagent_vm::VmError> {
        self.export_to_work_waiting(session_id, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    pub(super) async fn export_to_work_waiting(
        &self,
        session_id: &str,
        lock_wait: Duration,
    ) -> Result<u64, windagent_vm::VmError> {
        let started = Instant::now();
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result: Result<(u64, u64, u64, Vec<String>), windagent_vm::VmError> =
            match self.lock_vm_waiting(session_id, lock_wait).await {
                Ok(_guard) => match tokio::task::spawn_blocking(
                    move || -> Result<(u64, u64, u64, Vec<String>), windagent_vm::VmError> {
                        manager.sync_guest_to_work(&sid)?;
                        let changes = manager.work_changes(&sid).unwrap_or_default();
                        let total = changes.len() as u64;
                        let files_deleted = changes
                            .iter()
                            .filter(|change| change.kind == WorkChangeKind::Deleted)
                            .count() as u64;
                        let files_changed = total.saturating_sub(files_deleted);
                        let conflicts = manager.manifest_conflicts(&sid);
                        Ok((total, files_changed, files_deleted, conflicts))
                    },
                )
                .await
                {
                    Ok(inner) => inner,
                    Err(e) => Err(windagent_vm::VmError::Nvx {
                        kind: None,
                        message: format!("tác vụ xuất VM bị hủy: {e}"),
                    }),
                },
                Err(message) => Err(windagent_vm::VmError::Nvx {
                    kind: None,
                    message,
                }),
            };
        match &result {
            Ok((_, changed, deleted, conflicts)) => self.record_sync(
                session_id,
                VmSyncDirection::Export,
                VmSyncTrigger::User,
                *changed,
                *deleted,
                conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(e) => {
                let message = e.to_string();
                eprintln!("windagent-runtime-host: xuất thay đổi VM về work lỗi: {message}");
                self.record_sync(
                    session_id,
                    VmSyncDirection::Export,
                    VmSyncTrigger::User,
                    0,
                    0,
                    Vec::new(),
                    started.elapsed(),
                    Some(message),
                );
            }
        }
        result.map(|(total, _, _, _)| total)
    }
}
