//! Sao chép tệp thưa (scratch/template ext4) mà không cấp phát vùng rỗng:
//! trên NTFS chỉ đọc/ghi các khoảng đã cấp phát lấy từ
//! `FSCTL_QUERY_ALLOCATED_RANGES`, nên bản sao của template 16 GiB chỉ chiếm
//! vài trăm MiB trên đĩa. Hệ tệp không hỗ trợ ioctl (FAT/exFAT) hoặc hệ điều
//! hành khác rơi về `std::fs::copy`.

use std::io;
use std::path::Path;

/// Sao chép `src` sang `dst` (tạo mới/ghi đè). Trả kích thước logic (byte)
/// của tệp đích.
pub fn copy_sparse(src: &Path, dst: &Path) -> io::Result<u64> {
    #[cfg(windows)]
    {
        windows_impl::copy_sparse(src, dst)
    }
    #[cfg(not(windows))]
    {
        std::fs::copy(src, dst)
    }
}

/// Đánh dấu tệp là sparse (NTFS). Trả lỗi nếu hệ tệp không hỗ trợ.
#[cfg(windows)]
pub(crate) fn set_sparse(file: &std::fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    let mut returned = 0u32;
    // SAFETY: handle hợp lệ trong suốt lời gọi; không có buffer vào/ra,
    // lời gọi đồng bộ (không OVERLAPPED).
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub(crate) fn set_sparse(_file: &std::fs::File) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_QUERY_ALLOCATED_RANGES: u32 = 0x0009_40CF;
    const ERROR_MORE_DATA: i32 = 234;
    const COPY_CHUNK: usize = 1024 * 1024;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileRange {
        offset: i64,
        length: i64,
    }

    pub fn copy_sparse(src: &Path, dst: &Path) -> io::Result<u64> {
        match copy_by_ranges(src, dst)? {
            Some(len) => Ok(len),
            None => std::fs::copy(src, dst),
        }
    }

    fn copy_by_ranges(src: &Path, dst: &Path) -> io::Result<Option<u64>> {
        let mut input = File::open(src)?;
        let len = input.metadata()?.len();
        let mut output = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(dst)?;
        if set_sparse(&output).is_err() {
            return Ok(None);
        }
        output.set_len(len)?;
        let ranges = match allocated_ranges(&input, len) {
            Ok(ranges) => ranges,
            Err(_) => return Ok(None),
        };
        let mut buffer = vec![0u8; COPY_CHUNK];
        for (offset, length) in ranges {
            input.seek(SeekFrom::Start(offset))?;
            output.seek(SeekFrom::Start(offset))?;
            let mut remaining = length;
            while remaining > 0 {
                let want = usize::try_from(remaining.min(COPY_CHUNK as u64)).unwrap_or(COPY_CHUNK);
                input.read_exact(&mut buffer[..want])?;
                output.write_all(&buffer[..want])?;
                remaining -= want as u64;
            }
        }
        output.sync_all().ok();
        Ok(Some(len))
    }

    /// Các khoảng đã cấp phát (offset, length) của tệp thưa; lỗi khi ioctl
    /// không hỗ trợ để người gọi rơi về `std::fs::copy`.
    fn allocated_ranges(file: &File, len: u64) -> io::Result<Vec<(u64, u64)>> {
        let mut ranges = Vec::new();
        let mut start: i64 = 0;
        let total = i64::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "tệp quá lớn"))?;
        while start < total {
            let query = FileRange {
                offset: start,
                length: total - start,
            };
            let mut buffer = [FileRange::default(); 64];
            let mut returned = 0u32;
            // SAFETY: `query` và `buffer` sống trong lời gọi; kích thước truyền
            // đúng theo kiểu; `returned` là con trỏ hợp lệ.
            let ok = unsafe {
                DeviceIoControl(
                    file.as_raw_handle(),
                    FSCTL_QUERY_ALLOCATED_RANGES,
                    (&query as *const FileRange).cast(),
                    std::mem::size_of::<FileRange>() as u32,
                    buffer.as_mut_ptr().cast(),
                    std::mem::size_of_val(&buffer) as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_MORE_DATA) {
                    return Err(error);
                }
            }
            let count = returned as usize / std::mem::size_of::<FileRange>();
            if count == 0 {
                break;
            }
            let mut last_end = start;
            for range in &buffer[..count] {
                if range.length > 0 && range.offset >= 0 {
                    ranges.push((range.offset as u64, range.length as u64));
                    last_end = range.offset + range.length;
                }
            }
            if last_end <= start {
                break;
            }
            start = last_end;
            if ok != 0 {
                break;
            }
        }
        Ok(ranges)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_sparse_giu_noi_dung_va_khong_cap_phat_toan_bo() {
        let dir = std::env::temp_dir().join(format!(
            "windagent-sparse-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let src = dir.join("src.img");
        let dst = dir.join("dst.img");
        let size: u64 = 256 * 1024 * 1024;
        let head = b"HEAD-DATA";
        let middle = b"MIDDLE-DATA";
        let tail = b"TAIL-DATA";
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&src)
                .expect("tạo tệp nguồn");
            set_sparse(&file).expect("đánh dấu sparse tệp nguồn");
            file.set_len(size).expect("đặt độ dài");
            use std::io::{Seek, SeekFrom, Write};
            file.seek(SeekFrom::Start(0)).expect("seek đầu");
            file.write_all(head).expect("ghi đầu");
            let middle_off = size / 2;
            file.seek(SeekFrom::Start(middle_off)).expect("seek giữa");
            file.write_all(middle).expect("ghi giữa");
            file.seek(SeekFrom::Start(size - tail.len() as u64))
                .expect("seek cuối");
            file.write_all(tail).expect("ghi cuối");
        }
        let copied = copy_sparse(&src, &dst).expect("copy_sparse");
        assert_eq!(copied, size);
        assert_eq!(std::fs::metadata(&dst).expect("meta").len(), size);
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(&dst).expect("mở đích");
        let mut buf = vec![0u8; head.len().max(middle.len()).max(tail.len())];
        file.read_exact(&mut buf[..head.len()]).expect("đọc đầu");
        assert_eq!(&buf[..head.len()], head);
        file.seek(SeekFrom::Start(size / 2)).expect("seek giữa");
        file.read_exact(&mut buf[..middle.len()]).expect("đọc giữa");
        assert_eq!(&buf[..middle.len()], middle);
        file.seek(SeekFrom::Start(size - tail.len() as u64))
            .expect("seek cuối");
        file.read_exact(&mut buf[..tail.len()]).expect("đọc cuối");
        assert_eq!(&buf[..tail.len()], tail);
        // Vùng rỗng ở giữa phải là số 0 đọc ra.
        let mut hole = [0u8; 16];
        file.seek(SeekFrom::Start(size / 4))
            .expect("seek vùng rỗng");
        file.read_exact(&mut hole).expect("đọc vùng rỗng");
        assert_eq!(hole, [0u8; 16]);
        #[cfg(windows)]
        {
            let on_disk = compressed_size(&dst);
            assert!(
                on_disk < size / 8,
                "bản sao phải vẫn thưa: {on_disk} byte trên đĩa / {size} byte logic"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    fn compressed_size(path: &Path) -> u64 {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut high = 0u32;
        // SAFETY: đường dẫn wide sống trong lời gọi; `high` là con trỏ hợp lệ.
        let low = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(
                wide.as_ptr(),
                &mut high,
            )
        };
        assert_ne!(
            low,
            u32::MAX,
            "GetCompressedFileSizeW lỗi: {}",
            io::Error::last_os_error()
        );
        ((high as u64) << 32) | low as u64
    }
}
