//! Tập đường dẫn đã đổi của một watch.
//!
//! Đường dẫn là tương đối so với `root`, dùng `/`. Vượt
//! [`MAX_DIRTY_PATHS`] thì bật `overflow` để host đồng bộ toàn cây.

use std::collections::HashSet;

use windagent_guestd_proto::MAX_DIRTY_PATHS;

#[derive(Debug, Default)]
pub struct DirtySet {
    paths: HashSet<String>,
    overflow: bool,
}

impl DirtySet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Thêm một đường dẫn; trả về `true` nếu vượt giới hạn lần đầu.
    pub fn insert(&mut self, path: String) -> bool {
        if self.overflow {
            return false;
        }
        if self.paths.contains(&path) {
            return false;
        }
        if self.paths.len() >= MAX_DIRTY_PATHS {
            self.overflow = true;
            return true;
        }
        self.paths.insert(path);
        false
    }

    pub fn insert_many(&mut self, paths: impl IntoIterator<Item = String>) {
        for p in paths {
            self.insert(p);
        }
    }

    pub fn mark_overflow(&mut self) {
        self.overflow = true;
    }

    #[cfg(test)]
    pub fn is_overflow(&self) -> bool {
        self.overflow
    }

    /// Lấy và xóa toàn bộ tập hiện tại.
    pub fn drain(&mut self) -> (Vec<String>, bool) {
        let mut paths: Vec<String> = self.paths.drain().collect();
        paths.sort();
        let overflow = std::mem::take(&mut self.overflow);
        (paths, overflow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_va_khu_trung() {
        let mut d = DirtySet::new();
        assert!(!d.insert("a".into()));
        assert!(!d.insert("a".into()));
        assert!(!d.insert("b/c".into()));
        let (paths, overflow) = d.drain();
        assert_eq!(paths, vec!["a".to_string(), "b/c".to_string()]);
        assert!(!overflow);
        // Đã xóa: lần sau rỗng.
        let (paths, overflow) = d.drain();
        assert!(paths.is_empty());
        assert!(!overflow);
    }

    #[test]
    fn overflow_khi_vuot_gioi_han() {
        let mut d = DirtySet::new();
        for i in 0..MAX_DIRTY_PATHS {
            assert!(!d.insert(format!("p{i}")));
        }
        assert!(!d.is_overflow());
        assert!(d.insert("p-cuoi".into()));
        assert!(d.is_overflow());
        // Sau overflow không nhận thêm.
        assert!(!d.insert("p-nua".into()));
        let (paths, overflow) = d.drain();
        assert_eq!(paths.len(), MAX_DIRTY_PATHS);
        assert!(overflow);
        // Drain reset overflow.
        let (paths, overflow) = d.drain();
        assert!(paths.is_empty());
        assert!(!overflow);
    }

    #[test]
    fn mark_overflow_truc_tiep() {
        let mut d = DirtySet::new();
        d.insert("x".into());
        d.mark_overflow();
        let (paths, overflow) = d.drain();
        assert_eq!(paths, vec!["x".to_string()]);
        assert!(overflow);
    }
}
