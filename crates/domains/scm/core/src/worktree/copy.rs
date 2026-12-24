//! Independent copies from the main checkout into a worktree.

use std::path::Path;

use windagent_platform::link::is_link;

const MAX_COPY_DEPTH: u32 = 64;

pub(super) fn copy_entry(source: &Path, destination: &Path, depth: u32) -> Result<(), String> {
    if depth > MAX_COPY_DEPTH {
        return Err("cây sao chép quá sâu (có thể có vòng liên kết)".to_string());
    }
    let link_meta = std::fs::symlink_metadata(source).map_err(|error| error.to_string())?;
    if is_link(&link_meta, source) {
        let target = std::fs::metadata(source).map_err(|error| error.to_string())?;
        if target.is_dir() {
            // Never follow directory symlinks/junctions while copying: they
            // could pull external trees in or loop (FIX-3).
            return Err(format!(
                "không sao chép thư mục liên kết (symlink/junction): {}",
                source.display()
            ));
        }
    }
    let metadata = std::fs::metadata(source).map_err(|error| error.to_string())?;
    if metadata.is_dir() {
        std::fs::create_dir_all(destination).map_err(|error| error.to_string())?;
        let entries = std::fs::read_dir(source).map_err(|error| error.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let name = entry.file_name();
            copy_entry(&entry.path(), &destination.join(name), depth + 1)?;
        }
        return Ok(());
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(source, destination)
        .map(|_| ())
        .map_err(|error| error.to_string())
}
