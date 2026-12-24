//! Which sessions still exist, so machines nobody owns can be found.

use std::collections::HashSet;

use super::Machines;

impl Machines {
    /// Every session in memory, with a log on disk, or in the index.
    pub(crate) async fn live_session_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        if let Ok(sessions) = self.sessions.read() {
            ids.extend(sessions.keys().map(|id| id.as_str().to_string()));
        }
        let sessions_dir = self.profile_root.sessions_dir();
        let from_logs = tokio::task::spawn_blocking(move || session_ids_from_logs(&sessions_dir))
            .await
            .unwrap_or_default();
        ids.extend(from_logs);
        if let Some(access) = self.index.try_access().await {
            let mut workspaces: Vec<windagent_types::WorkspaceId> = self
                .records()
                .into_iter()
                .map(|record| record.workspace_id)
                .collect();
            if let Ok(loaded) = self.workspaces.read() {
                for id in loaded.keys() {
                    if !workspaces.contains(id) {
                        workspaces.push(id.clone());
                    }
                }
            }
            if !workspaces.is_empty() {
                let path = access.path.clone();
                let from_index = tokio::task::spawn_blocking(move || {
                    let Ok(reader) = windagent_session_store::index::IndexReader::open(&path)
                    else {
                        return Vec::new();
                    };
                    let mut found = Vec::new();
                    for workspace in workspaces {
                        if let Ok(rows) = reader.sessions(&workspace) {
                            found.extend(rows.into_iter().map(|row| row.id.as_str().to_string()));
                        }
                    }
                    found
                })
                .await
                .unwrap_or_default();
                ids.extend(from_index);
            }
        }
        ids
    }
}

/// Quét thư mục log phiên của store (`sessions/<yyyy>/<id>.jsonl`), không
/// đi theo liên kết tượng trưng/reparse point.
fn session_ids_from_logs(dir: &std::path::Path) -> Vec<String> {
    let mut ids = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if windagent_vm::winproc::is_link_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if windagent_vm::paths::valid_session_id(stem) {
                ids.push(stem.to_string());
            }
        }
    }
    ids
}
