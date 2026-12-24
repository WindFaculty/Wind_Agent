//! Host manifest operations on [`VmManager`]: snapshot, import plan, conflict
//! tracking and three-way merge between workspace, `work\` and manifest.

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::{VmError, VmResult};
use crate::manifest::{
    FileSig, GuestChanges, HostManifest, ImportPlan, MergeReport, WorkChange, copy_regular,
    diff_trees, excluded_from_import, import_sig, is_reparse, remove_regular, scan_tree, sig_eq,
    sig_eq_option, tree_sig,
};
use crate::paths::SessionPaths;
use crate::saved::write_atomic;

use super::VmManager;

impl VmManager {
    fn load_manifest(&self, paths: &SessionPaths) -> HostManifest {
        let path = paths.host_manifest_json();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                eprintln!("[windagent-vm] host-manifest.json hỏng ({e}); dùng manifest trống");
                HostManifest::new()
            }),
            Err(_) => HostManifest::new(),
        }
    }

    fn import_manifest(&self, paths: &SessionPaths) -> VmResult<HostManifest> {
        let path = paths.host_manifest_json();
        let bytes = std::fs::read(&path)
            .map_err(|e| VmError::invalid(format!("{}: {e}", path.display())))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| VmError::invalid(format!("{}: {e}", path.display())))
    }

    fn save_manifest(&self, paths: &SessionPaths, manifest: &HostManifest) -> VmResult<()> {
        let bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|e| VmError::invalid(format!("không tuần tự hóa manifest được: {e}")))?;
        let path = paths.host_manifest_json();
        write_atomic(&path, &bytes)
            .map_err(|e| VmError::invalid(format!("{}: {e}", path.display())))
    }

    /// Ghi cơ sở từ workspace thật (gọi ngay sau lần staged đầu tiên).
    pub fn stage_manifest(&self, session_id: &str, workspace_root: &Path) -> VmResult<()> {
        let paths = self.paths(session_id)?;
        let mut manifest = HostManifest::new();
        manifest.base = tree_sig(workspace_root, None);
        self.save_manifest(&paths, &manifest)
    }

    /// Xung đột đồng bộ hiện tại (để vm/status hiển thị).
    pub fn manifest_conflicts(&self, session_id: &str) -> Vec<String> {
        let Ok(paths) = self.paths(session_id) else {
            return Vec::new();
        };
        self.load_manifest(&paths).conflicts
    }

    /// Thay đổi của `work\` so với cơ sở host — KHÔNG chạy git trên thư mục
    /// guest kiểm soát (C1). Chỉ băm cây phía host.
    pub fn work_changes(&self, session_id: &str) -> VmResult<Vec<WorkChange>> {
        let paths = self.paths(session_id)?;
        let manifest = self.load_manifest(&paths);
        let work_now = tree_sig(&paths.work_dir(), Some(&manifest.base));
        Ok(diff_trees(&manifest.base, &work_now))
    }

    /// Ảnh chụp chữ ký cây `work\` hiện tại. `cache` (mặc định: cơ sở của
    /// manifest) cho phép tái dùng hash khi size+mtime không đổi, nên hai lần
    /// chụp liên tiếp quanh một lần đồng bộ chỉ băm các tệp vừa đổi.
    pub fn work_tree_sig(
        &self,
        session_id: &str,
        cache: Option<&BTreeMap<String, FileSig>>,
    ) -> VmResult<BTreeMap<String, FileSig>> {
        let paths = self.paths(session_id)?;
        match cache {
            Some(cache) => Ok(tree_sig(&paths.work_dir(), Some(cache))),
            None => {
                let manifest = self.load_manifest(&paths);
                Ok(tree_sig(&paths.work_dir(), Some(&manifest.base)))
            }
        }
    }

    /// Kế hoạch nhập ba chiều (R2-1): chỉ chép/xóa các đường dẫn guest đổi
    /// mà host không đổi so với cơ sở; cả hai cùng đổi khác nhau (kể cả một
    /// phía xóa khi phía kia sửa) → xung đột, không ghi.
    pub fn import_plan(&self, session_id: &str, workspace_root: &Path) -> VmResult<ImportPlan> {
        self.import_plan_for(session_id, workspace_root, &GuestChanges::unknown())
    }

    /// Như [`Self::import_plan`] nhưng khi `changes.complete`, chỉ kiểm tra
    /// (băm/ký tên) đúng các đường dẫn scan liệt kê ở cả hai phía thay vì
    /// quét toàn cây `work\`; các thay đổi không được liệt kê bị bỏ qua cho
    /// tới lần đồng bộ toàn phần kế tiếp. Kiểm tra ba chiều cho từng đường
    /// dẫn vẫn giữ nguyên — scan chỉ thu hẹp tập ứng viên, không tin nội
    /// dung guest tự khai.
    pub fn import_plan_for(
        &self,
        session_id: &str,
        workspace_root: &Path,
        changes: &GuestChanges,
    ) -> VmResult<ImportPlan> {
        self.import_plan_inner(session_id, workspace_root, changes)
            .map(|(plan, _)| plan)
    }

    /// Như [`Self::import_plan`] nhưng trả kèm thay đổi của `work\` so với cơ
    /// sở, tính trong cùng một lần băm cây (dùng cho `vm/changes` để không
    /// băm `work\` hai lần mỗi lần poll).
    pub fn import_plan_with_changes(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> VmResult<(ImportPlan, Vec<WorkChange>)> {
        self.import_plan_inner(session_id, workspace_root, &GuestChanges::unknown())
    }

    /// Lõi chung của [`Self::import_plan_for`] và
    /// [`Self::import_plan_with_changes`]. Danh sách thay đổi `work\` chỉ đầy
    /// đủ khi quét toàn cây (`!changes.complete`); với scan của guest nó rỗng.
    fn import_plan_inner(
        &self,
        session_id: &str,
        workspace_root: &Path,
        changes: &GuestChanges,
    ) -> VmResult<(ImportPlan, Vec<WorkChange>)> {
        let paths = self.paths(session_id)?;
        let manifest = self.import_manifest(&paths)?;
        let base = &manifest.base;
        let work = paths.work_dir();
        let meta = work
            .symlink_metadata()
            .map_err(|e| VmError::invalid(format!("{}: {e}", work.display())))?;
        if !meta.is_dir() || is_reparse(&meta) || meta.is_symlink() {
            return Err(VmError::invalid(format!(
                "thư mục work không hợp lệ: {}",
                work.display()
            )));
        }
        // canonicalize trả đường dẫn verbatim trên Windows, kể cả khi cây sâu hơn MAX_PATH.
        let work = work
            .canonicalize()
            .map_err(|e| VmError::invalid(format!("{}: {e}", work.display())))?;
        let host = workspace_root
            .canonicalize()
            .map_err(|e| VmError::invalid(format!("{}: {e}", workspace_root.display())))?;
        let mut plan = ImportPlan::default();
        let mut work_changes: Vec<WorkChange> = Vec::new();
        let (work_now, candidates): (BTreeMap<String, FileSig>, Vec<String>) = if changes.complete {
            let mut now = BTreeMap::new();
            let mut listed: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for path in changes.changed.iter().chain(&changes.deleted) {
                if excluded_from_import(path) || !seen.insert(path.clone()) {
                    continue;
                }
                listed.push(path.clone());
                // Đường dẫn vừa bị sửa vừa "bị xóa" trong listing (dòng
                // cũ/mới khác size/mtime) vẫn nằm ở đây: còn tệp trên đĩa
                // thì nó là thay đổi, vắng mặt thì là xóa — vòng kiểm tra
                // ba chiều bên dưới quyết định theo `work_now`.
                match import_sig(&work, path) {
                    Ok(Some(sig)) => {
                        now.insert(path.clone(), sig);
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        plan.conflict_reasons.insert(path.clone(), reason);
                    }
                }
            }
            listed.sort();
            (now, listed)
        } else {
            let now = scan_tree(&work, Some(base), Some(&mut plan.conflict_reasons));
            if let Some(reason) = plan.conflict_reasons.remove("") {
                return Err(VmError::invalid(format!("{}: {reason}", work.display())));
            }
            let changes = diff_trees(base, &now);
            let candidates = changes.iter().map(|change| change.path.clone()).collect();
            work_changes = changes;
            (now, candidates)
        };
        // Chỉ kiểm tra phía host cho tệp guest đã đổi. Không suy ra xóa
        // từ việc không đọc được một tệp hoặc thư mục cha.
        for path in candidates {
            if excluded_from_import(&path)
                || plan.conflict_reasons.contains_key(&path)
                || path
                    .match_indices('/')
                    .any(|(i, _)| plan.conflict_reasons.contains_key(&path[..i]))
            {
                continue;
            }
            // Kiểm tra cả đường dẫn cũ trong manifest trước khi đọc từ host.
            let h = match import_sig(&host, &path) {
                Ok(h) => h,
                Err(e) => {
                    plan.conflict_reasons.insert(path, e);
                    continue;
                }
            };
            let w = work_now.get(&path);
            if !sig_eq_option(base.get(&path), h.as_ref()) && !sig_eq_option(h.as_ref(), w) {
                plan.conflict_reasons
                    .insert(path, "host và guest cùng thay đổi".into());
            } else if w.is_none() {
                plan.to_delete.push(path);
            } else {
                plan.to_copy.push(path);
            }
        }
        plan.conflicts = plan.conflict_reasons.keys().cloned().collect();
        Ok((plan, work_changes))
    }

    /// Ghi thêm các xung đột phát hiện lúc nhập vào manifest (hợp nhất với cũ).
    pub fn record_conflicts(&self, session_id: &str, conflicts: &[String]) -> VmResult<()> {
        if conflicts.is_empty() {
            return Ok(());
        }
        let paths = self.paths(session_id)?;
        let mut manifest = self.import_manifest(&paths)?;
        for c in conflicts {
            if !manifest.conflicts.contains(c) {
                manifest.conflicts.push(c.clone());
            }
        }
        manifest.conflicts.sort();
        self.save_manifest(&paths, &manifest)
    }

    /// Đánh dấu các đường dẫn đã nhập về workspace: cơ sở tiến theo nội dung
    /// hiện tại của `work\` cho các đường dẫn đó.
    pub fn mark_imported(
        &self,
        session_id: &str,
        imported: &[String],
        deleted: &[String],
    ) -> VmResult<()> {
        let paths = self.paths(session_id)?;
        if imported.is_empty() && deleted.is_empty() {
            return Ok(());
        }
        let mut manifest = self.import_manifest(&paths)?;
        let work = paths.work_dir();
        let work = work
            .canonicalize()
            .map_err(|e| VmError::invalid(format!("{}: {e}", work.display())))?;
        for path in imported {
            let sig = import_sig(&work, path)
                .map_err(|e| VmError::invalid(format!("{path}: {e}")))?
                .ok_or_else(|| VmError::NotFound(work.join(path)))?;
            manifest.base.insert(path.clone(), sig);
        }
        for path in deleted {
            manifest.base.remove(path);
        }
        manifest
            .conflicts
            .retain(|c| !imported.contains(c) && !deleted.contains(c));
        self.save_manifest(&paths, &manifest)
    }

    /// Hợp nhất ba chiều host → `work\` (H1). Sau lần hợp nhất, `/tmp/work`
    /// trong guest được đồng bộ từ `work\` bởi tầng trên.
    pub fn merge_host_into_work(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> VmResult<MergeReport> {
        let paths = self.paths(session_id)?;
        let work_dir = paths.work_dir();
        std::fs::create_dir_all(&work_dir)?;
        let mut manifest = self.load_manifest(&paths);
        let host_now = tree_sig(workspace_root, Some(&manifest.base));
        let work_now = tree_sig(&work_dir, Some(&manifest.base));
        let base = manifest.base.clone();
        let mut new_base = base.clone();
        let mut report = MergeReport::default();

        // Đường dẫn đã có trong cơ sở: xử lý theo (host, work) vs base.
        for (path, base_sig) in &base {
            let host_sig = host_now.get(path);
            let work_sig = work_now.get(path);
            match (host_sig, work_sig) {
                (None, None) => {
                    new_base.remove(path);
                }
                (None, Some(w)) if sig_eq(w, base_sig) => {
                    // Host xóa, guest không đổi → xóa khỏi work.
                    remove_regular(&work_dir, path)?;
                    new_base.remove(path);
                    report.deleted_from_work.push(path.clone());
                }
                (None, Some(_)) => report.conflicts.push(path.clone()),
                (Some(h), None) if sig_eq(h, base_sig) => {
                    // Guest xóa, host không đổi → chấp nhận xóa.
                    new_base.remove(path);
                }
                (Some(_), None) => report.conflicts.push(path.clone()),
                (Some(h), Some(w)) if sig_eq(h, base_sig) => {
                    // Host không đổi → giữ bản guest (đã sửa hay không).
                    let _ = w;
                }
                (Some(h), Some(w)) if sig_eq(w, base_sig) => {
                    copy_regular(
                        &workspace_root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)),
                        &work_dir,
                        path,
                    )?;
                    new_base.insert(path.clone(), h.clone());
                    report.copied_to_work.push(path.clone());
                }
                (Some(h), Some(w)) if sig_eq(h, w) => {
                    new_base.insert(path.clone(), h.clone());
                }
                (Some(_), Some(_)) => report.conflicts.push(path.clone()),
            }
        }
        // Đường dẫn mới phía host (chưa có trong cơ sở).
        for (path, host_sig) in &host_now {
            if base.contains_key(path) {
                continue;
            }
            match work_now.get(path) {
                None => {
                    copy_regular(
                        &workspace_root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)),
                        &work_dir,
                        path,
                    )?;
                    new_base.insert(path.clone(), host_sig.clone());
                    report.copied_to_work.push(path.clone());
                }
                Some(w) if sig_eq(w, host_sig) => {
                    new_base.insert(path.clone(), host_sig.clone());
                }
                Some(_) => report.conflicts.push(path.clone()),
            }
        }
        // Guest thêm mới (chỉ có trong work): giữ nguyên, KHÔNG đưa vào cơ sở
        // cho tới khi nhập về workspace (mark_imported).
        manifest.base = new_base;
        manifest.conflicts = report.conflicts.clone();
        self.save_manifest(&paths, &manifest)?;
        if !report.conflicts.is_empty() {
            eprintln!(
                "[windagent-vm] hợp nhất lượt cho {session_id} có {} xung đột (giữ bản guest trong work): {:?}",
                report.conflicts.len(),
                report.conflicts
            );
        }
        Ok(report)
    }
}
