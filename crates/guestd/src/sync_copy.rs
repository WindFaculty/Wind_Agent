//! Lõi `SyncCopy`: kiểm tra đường dẫn tương đối bằng
//! [`windagent_guestd_proto::valid_relative_path`] rồi gọi phần hệ điều hành.
//!
//! Lỗi từng mục được ghi vào `errors`, không dừng cả lô. Đường dẫn nguồn
//! không tồn tại được xem như xóa ở đích và tính vào `deleted`.

use std::path::Path;

use windagent_guestd_proto::{SyncCopyRequest, SyncCopyResult, valid_relative_path};

/// Kết quả sao một đường dẫn từ phía filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    /// Đã sao chép sang đích.
    Copied,
    /// Nguồn không tồn tại nên đã xóa (hoặc coi như đã xóa) ở đích.
    DeletedMissing,
}

/// Phần filesystem của `SyncCopy` (Linux thật hoặc bản giả trong test).
pub trait SyncCopyFs {
    fn copy_path(&self, src_root: &Path, dst_root: &Path, rel: &str)
    -> Result<CopyOutcome, String>;

    fn delete_path(&self, dst_root: &Path, rel: &str) -> Result<(), String>;
}

/// Chạy toàn bộ yêu cầu `SyncCopy` với một backend filesystem.
pub fn run_sync_copy(request: &SyncCopyRequest, fs: &impl SyncCopyFs) -> SyncCopyResult {
    let mut result = SyncCopyResult::default();
    let src_root = Path::new(&request.src_root);
    let dst_root = Path::new(&request.dst_root);

    for path in &request.paths {
        if !valid_relative_path(path) {
            result
                .errors
                .push((path.clone(), "đường dẫn tương đối không hợp lệ".to_string()));
            continue;
        }
        match fs.copy_path(src_root, dst_root, path) {
            Ok(CopyOutcome::Copied) => result.copied += 1,
            Ok(CopyOutcome::DeletedMissing) => result.deleted += 1,
            Err(e) => result.errors.push((path.clone(), e)),
        }
    }

    for path in &request.delete {
        if !valid_relative_path(path) {
            result
                .errors
                .push((path.clone(), "đường dẫn tương đối không hợp lệ".to_string()));
            continue;
        }
        match fs.delete_path(dst_root, path) {
            Ok(()) => result.deleted += 1,
            Err(e) => result.errors.push((path.clone(), e)),
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct RecordingFs {
        copies: RefCell<Vec<String>>,
        deletes: RefCell<Vec<String>>,
        fail_copies: Vec<String>,
        missing: Vec<String>,
    }

    impl SyncCopyFs for RecordingFs {
        fn copy_path(
            &self,
            _src_root: &Path,
            _dst_root: &Path,
            rel: &str,
        ) -> Result<CopyOutcome, String> {
            if self.fail_copies.iter().any(|p| p == rel) {
                return Err("lỗi giả".into());
            }
            self.copies.borrow_mut().push(rel.to_string());
            if self.missing.iter().any(|p| p == rel) {
                Ok(CopyOutcome::DeletedMissing)
            } else {
                Ok(CopyOutcome::Copied)
            }
        }

        fn delete_path(&self, _dst_root: &Path, rel: &str) -> Result<(), String> {
            if self.fail_copies.iter().any(|p| p == rel) {
                return Err("lỗi xóa giả".into());
            }
            self.deletes.borrow_mut().push(rel.to_string());
            Ok(())
        }
    }

    #[test]
    fn tu_choi_duong_dan_xau_va_tiep_tuc_lo_loi() {
        let fs = RecordingFs {
            fail_copies: vec!["b/fail".into()],
            missing: vec!["c/mat".into()],
            ..Default::default()
        };
        let req = SyncCopyRequest {
            src_root: "/work".into(),
            dst_root: "/tmp/work".into(),
            paths: vec![
                "a.txt".into(),
                "../thoat".into(),
                "b/fail".into(),
                "c/mat".into(),
                "/tuyet-doi".into(),
            ],
            delete: vec!["cu".into(), "a//b".into()],
        };
        let res = run_sync_copy(&req, &fs);
        assert_eq!(res.copied, 1);
        assert_eq!(res.deleted, 2); // c/mat + delete "cu"
        assert_eq!(res.errors.len(), 4);
        assert_eq!(res.errors[0].0, "../thoat");
        assert_eq!(res.errors[1].0, "b/fail");
        assert_eq!(res.errors[2].0, "/tuyet-doi");
        assert_eq!(res.errors[3].0, "a//b");
        // Mục lỗi/không hợp lệ không được gọi tới filesystem.
        assert_eq!(*fs.copies.borrow(), vec!["a.txt", "c/mat"]);
        assert_eq!(*fs.deletes.borrow(), vec!["cu"]);
    }
}
