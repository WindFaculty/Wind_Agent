//! Ring buffer theo luồng (stdout/stderr) của một exec.
//!
//! Offset là số byte tuyệt đối đã ghi kể từ đầu luồng, tăng liên tục và
//! không reset khi kết nối mất. Khi host đọc từ offset đã bị cắt khỏi ring,
//! trả về số byte bị mất (`dropped`) để host biết.

use std::collections::VecDeque;

use windagent_guestd_proto::OUTPUT_RING_BYTES;

#[derive(Debug, Clone)]
pub struct RingBuffer {
    buf: VecDeque<u8>,
    /// Tổng số byte đã ghi (offset kế tiếp).
    total: u64,
    capacity: usize,
}

impl Default for RingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl RingBuffer {
    pub fn new() -> Self {
        Self::with_capacity(OUTPUT_RING_BYTES)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: VecDeque::new(),
            total: 0,
            capacity,
        }
    }

    pub fn total_len(&self) -> u64 {
        self.total
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buf.len()
    }

    /// Ghi thêm byte vào cuối luồng; trả về offset bắt đầu của phần vừa ghi.
    pub fn write(&mut self, bytes: &[u8]) -> u64 {
        let start = self.total;
        self.total = self.total.saturating_add(bytes.len() as u64);
        if self.capacity == 0 {
            return start;
        }
        if bytes.len() >= self.capacity {
            self.buf.clear();
            let keep = &bytes[bytes.len() - self.capacity..];
            self.buf.extend(keep.iter().copied());
        } else {
            self.buf.extend(bytes.iter().copied());
            while self.buf.len() > self.capacity {
                self.buf.pop_front();
            }
        }
        start
    }

    /// Đọc từ offset tuyệt đối `offset` tới cuối luồng.
    ///
    /// Trả về `(dropped, bytes)`: `dropped` là số byte từ `offset` đến đầu
    /// ring (đã bị cắt); `bytes` là phần còn giữ được. Offset vượt quá tổng
    /// độ dài trả về rỗng, không báo mất.
    pub fn read_from(&self, offset: u64) -> (u64, Vec<u8>) {
        let oldest = self.total.saturating_sub(self.buf.len() as u64);
        if offset >= self.total {
            return (0, Vec::new());
        }
        let start = offset.max(oldest);
        let dropped = start - offset;
        let idx = (start - oldest) as usize;
        let bytes = self.buf.iter().skip(idx).copied().collect();
        (dropped, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghi_doc_offset_va_dropped() {
        let mut r = RingBuffer::with_capacity(8);
        assert_eq!(r.write(b"abc"), 0);
        assert_eq!(r.total_len(), 3);
        assert_eq!(r.read_from(0), (0, b"abc".to_vec()));

        assert_eq!(r.write(b"defgh"), 3);
        assert_eq!(r.total_len(), 8);
        assert_eq!(r.read_from(3), (0, b"defgh".to_vec()));

        assert_eq!(r.write(b"ijkl"), 8);
        assert_eq!(r.total_len(), 12);
        assert_eq!(r.len(), 8);
        // Offset 0 bị cắt 4 byte đầu; còn "efghijkl".
        let (dropped, bytes) = r.read_from(0);
        assert_eq!(dropped, 4);
        assert_eq!(bytes, b"efghijkl".to_vec());
        // Đọc từ trong ring: không mất.
        let (dropped, bytes) = r.read_from(6);
        assert_eq!(dropped, 0);
        assert_eq!(bytes, b"ghijkl".to_vec());
        // Offset vượt quá tổng: rỗng.
        assert_eq!(r.read_from(99), (0, Vec::new()));
    }

    #[test]
    fn ghi_mot_lan_lon_hon_ring() {
        let mut r = RingBuffer::with_capacity(4);
        assert_eq!(r.write(b"abcdef"), 0);
        assert_eq!(r.total_len(), 6);
        let (dropped, bytes) = r.read_from(0);
        assert_eq!(dropped, 2);
        assert_eq!(bytes, b"cdef".to_vec());
        let (dropped, bytes) = r.read_from(2);
        assert_eq!(dropped, 0);
        assert_eq!(bytes, b"cdef".to_vec());
    }
}
