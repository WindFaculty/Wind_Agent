use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

/// Atomically writes `bytes` to `destination` via a sibling temp file +
/// `sync_all` + `fs::rename`.
pub fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or_else(|| format!("Đường dẫn không có thư mục cha: {}", destination.display()))?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Không tạo được thư mục {}: {error}", parent.display()))?;
    let temp_name = format!(
        ".tmp-{}-{}.part",
        destination
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "plan".to_string()),
        uuid::Uuid::new_v4()
    );
    let temp_path = parent.join(temp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("Không ghi được tệp tạm: {error}"));
    }
    if let Err(error) = fs::rename(&temp_path, destination) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "Không đổi tên tệp tạm sang {}: {error}",
            destination.display()
        ));
    }
    Ok(())
}
