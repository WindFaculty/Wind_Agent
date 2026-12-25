//! `saved-vm.json`: trạng thái để gắn lại máy ảo giữa các tiến trình host
//! (đợt V1/V5). Tệp chứa **capability điều khiển** — bí mật ngang quyền
//! điều khiển VM, nên:
//!
//! - Toàn bộ nội dung được bọc DPAPI (CurrentUser) khi chạy trên Windows;
//!   tệp trên đĩa có dạng envelope `{"windagent_vm_encrypted":true,"data":"<base64>"}`.
//! - Nếu DPAPI không khả dụng (không phải Windows), ghi JSON thường nhưng
//!   thư mục phiên là thư mục riêng tư (ACL chỉ chủ sở hữu) — tương đương
//!   hành vi PoC P4.
//! - Ghi nguyên tử qua tệp tạm + fsync + rename như vmctl.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{VmError, VmResult};
use crate::paths::SessionPaths;
use crate::spec::VmSpec;

pub use nvx::host::process::ProcessRef;
pub use nvx::host::runtime::RuntimeIdentity;
pub use nvx::host::vm::{SavedVm, VmDir, VmOutputs};

/// Đích guest mặc định của thư mục chia sẻ.
pub const GUEST_WORK_TARGET: &str = "/work";
/// Thư mục làm việc chính trong guest (trên scratch ext4, nhanh và không
/// vướng ngưỡng E2BIG của virtio-fs — POC-G6-008). Dưới `/tmp` vì workload
/// UID thường không tạo được thư mục ở gốc `/` (chỉ root làm được — đo thật
/// ở smoke WHP 2026-12-13); nếu `/tmp` là tmpfs thì sau reboot thư mục được
/// chuẩn bị lại từ `work\` mỗi lần boot mới.
pub const GUEST_SANDBOX_WORKDIR: &str = "/tmp/work";

/// Phần của `VmOutputs` ghi xuống đĩa (nvx không có serde cho kiểu này).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputsFile {
    pub log: PathBuf,
    pub outcome: PathBuf,
    pub endpoint: String,
    pub console: Option<String>,
    /// Socket quản lý ttrpc của OpenVMM (fork) khi VM boot có capacity RAM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management: Option<PathBuf>,
    /// Đường dẫn gốc relay virtio-vsock khi VM bật vsock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vsock: Option<PathBuf>,
}

impl From<&VmOutputs> for OutputsFile {
    fn from(o: &VmOutputs) -> Self {
        Self {
            log: o.log.clone(),
            outcome: o.outcome.clone(),
            endpoint: o.endpoint.clone(),
            console: o.console.clone(),
            management: o.management.clone(),
            vsock: o.vsock.clone(),
        }
    }
}

impl From<&OutputsFile> for VmOutputs {
    fn from(o: &OutputsFile) -> Self {
        Self {
            log: o.log.clone(),
            outcome: o.outcome.clone(),
            endpoint: o.endpoint.clone(),
            console: o.console.clone(),
            management: o.management.clone(),
            vsock: o.vsock.clone(),
        }
    }
}

/// Nội dung logic của `saved-vm.json` (trước khi bọc DPAPI).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedFile {
    pub vm_dir: PathBuf,
    pub endpoint: String,
    /// Capability 32 byte dạng hex.
    pub capability_hex: String,
    pub process: ProcessRef,
    pub runtime: RuntimeIdentity,
    pub outputs: OutputsFile,
    pub scratch: PathBuf,
    pub uid: u32,
    pub gid: u32,
    /// Đặc tả đã áp dụng lúc boot (để resize/set_network biết điểm khởi đầu).
    #[serde(default)]
    pub spec: Option<VmSpec>,
    #[serde(default)]
    pub network_desc: String,
    #[serde(default)]
    pub guest_network: String,
    #[serde(default)]
    pub root_mode: bool,
    #[serde(default)]
    pub shares: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct EncryptedEnvelope {
    windagent_vm_encrypted: bool,
    data: String,
    /// Plaintext process reference so liveness checks can reject stopped VMs
    /// before calling DPAPI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process: Option<ProcessRef>,
}

#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> VmResult<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(VmError::invalid("capability_hex không phải hex hợp lệ"));
    }
    Ok((0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex đã kiểm tra"))
        .collect())
}

// --- base64 tối giản (tránh thêm dependency chỉ cho một chỗ dùng) ---

const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[must_use]
pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn b64_val(c: u8) -> VmResult<u32> {
    match c {
        b'A'..=b'Z' => Ok((c - b'A') as u32),
        b'a'..=b'z' => Ok((c - b'a' + 26) as u32),
        b'0'..=b'9' => Ok((c - b'0' + 52) as u32),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(VmError::invalid("kí tự base64 không hợp lệ")),
    }
}

pub fn b64_decode(s: &str) -> VmResult<Vec<u8>> {
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err(VmError::invalid("độ dài base64 không hợp lệ"));
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|&&b| b == b'=').count();
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        let v2 = if chunk[2] == b'=' {
            0
        } else {
            b64_val(chunk[2])?
        };
        let v3 = if chunk[3] == b'=' {
            0
        } else {
            b64_val(chunk[3])?
        };
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

/// Bọc/gỡ một khối bằng DPAPI CurrentUser (chỉ Windows).
#[cfg(windows)]
pub fn dpapi_protect(data: &[u8]) -> VmResult<Vec<u8>> {
    dpapi_crypt(data, true)
}

#[cfg(windows)]
pub fn dpapi_unprotect(data: &[u8]) -> VmResult<Vec<u8>> {
    dpapi_crypt(data, false)
}

#[cfg(windows)]
fn dpapi_crypt(data: &[u8], protect: bool) -> VmResult<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };
    // SAFETY: input blob trỏ tới buffer sống trong lúc gọi; output blob do
    // Windows cấp phát và được LocalFree đúng một lần ở mọi nhánh.
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(data.len())
                .map_err(|_| VmError::invalid("dữ liệu DPAPI quá lớn"))?,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = if protect {
            CryptProtectData(
                &input,
                windows_sys::w!("WindAgent VM saved state"),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(VmError::unavailable(format!(
                "DPAPI {} thất bại (mã Win32 {})",
                if protect { "mã hóa" } else { "giải mã" },
                windows_sys::Win32::Foundation::GetLastError()
            )));
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(not(windows))]
pub fn dpapi_protect(_data: &[u8]) -> VmResult<Vec<u8>> {
    Err(VmError::unavailable("DPAPI chỉ có trên Windows"))
}

#[cfg(not(windows))]
pub fn dpapi_unprotect(_data: &[u8]) -> VmResult<Vec<u8>> {
    Err(VmError::unavailable("DPAPI chỉ có trên Windows"))
}

/// Máy nền này có bọc được DPAPI không.
#[must_use]
pub fn dpapi_available() -> bool {
    cfg!(windows)
}

/// Ghi `saved-vm.json` nguyên tử; bọc DPAPI khi khả dụng.
pub fn save_saved_vm(paths: &SessionPaths, file: &SavedFile) -> VmResult<()> {
    let plain = serde_json::to_vec_pretty(file)
        .map_err(|e| VmError::invalid(format!("không tuần tự hóa saved-vm được: {e}")))?;
    let bytes = match dpapi_protect(&plain) {
        Ok(sealed) => {
            let envelope = EncryptedEnvelope {
                windagent_vm_encrypted: true,
                data: b64_encode(&sealed),
                process: Some(file.process.clone()),
            };
            serde_json::to_vec_pretty(&envelope)
                .map_err(|e| VmError::invalid(format!("không tuần tự hóa envelope được: {e}")))?
        }
        Err(_) => plain,
    };
    write_atomic(&paths.saved_vm_json(), &bytes)
}

/// Reads the saved process reference without invoking DPAPI when the envelope
/// carries it in plaintext. Returns `Ok(None)` for older envelopes that only
/// store the process reference inside the encrypted payload.
pub fn peek_saved_process(paths: &SessionPaths) -> VmResult<Option<ProcessRef>> {
    let path = paths.saved_vm_json();
    let raw = std::fs::read(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VmError::NotFound(path.clone())
        } else {
            VmError::Io(e)
        }
    })?;
    if let Ok(env) = serde_json::from_slice::<EncryptedEnvelope>(&raw)
        && env.windagent_vm_encrypted
    {
        return Ok(env.process);
    }
    let file: SavedFile = serde_json::from_slice(&raw)
        .map_err(|e| VmError::invalid(format!("saved-vm.json hỏng: {e}")))?;
    Ok(Some(file.process))
}

/// Đọc `saved-vm.json` (tự nhận diện envelope DPAPI hoặc JSON thường như PoC).
pub fn load_saved_vm(paths: &SessionPaths) -> VmResult<(SavedFile, SavedVm)> {
    let path = paths.saved_vm_json();
    let raw = std::fs::read(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VmError::NotFound(path.clone())
        } else {
            VmError::Io(e)
        }
    })?;
    let plain: Vec<u8> = if let Ok(env) = serde_json::from_slice::<EncryptedEnvelope>(&raw)
        && env.windagent_vm_encrypted
    {
        let sealed = b64_decode(&env.data)?;
        dpapi_unprotect(&sealed)?
    } else {
        raw
    };
    let file: SavedFile = serde_json::from_slice(&plain)
        .map_err(|e| VmError::invalid(format!("saved-vm.json hỏng: {e}")))?;
    let cap = unhex(&file.capability_hex)?;
    if cap.len() != 32 {
        return Err(VmError::invalid(format!(
            "capability là {} byte, cần 32",
            cap.len()
        )));
    }
    let mut capability = [0u8; 32];
    capability.copy_from_slice(&cap);
    let saved = SavedVm {
        vm_dir: VmDir::open(&file.vm_dir)?,
        endpoint: file.endpoint.clone(),
        capability,
        process: file.process.clone(),
        runtime: file.runtime.clone(),
        management: file.outputs.management.clone(),
        vsock: file.outputs.vsock.clone(),
    };
    Ok((file, saved))
}

/// Ghi nguyên tử: tệp tạm cùng thư mục → fsync → rename (thắng cả khi
/// tiến trình chết giữa chừng, như vmctl P4). Tên tệp tạm duy nhất theo
/// tiến trình + bộ đếm + nano thời gian để nhiều luồng ghi cùng tệp không
/// truncate/rename trùng nhau.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> VmResult<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => {
            path.with_file_name(format!(".{name}.{}.{seq}.{nanos}.tmp", std::process::id()))
        }
        None => path.with_extension(format!("{}.{seq}.{nanos}.tmp", std::process::id())),
    };
    let mut fh = std::fs::File::create(&tmp)?;
    fh.write_all(bytes)?;
    fh.sync_all()?;
    drop(fh);
    std::fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent()
        && let Ok(d) = std::fs::File::open(parent)
    {
        d.sync_all().ok();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for data in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0u8, 255, 128, 9, 9, 9][..],
        ] {
            let enc = b64_encode(data);
            assert_eq!(b64_decode(&enc).expect("decode"), data);
        }
        assert!(b64_decode("!!!").is_err());
    }

    #[test]
    fn hex_roundtrip_va_loi() {
        assert_eq!(hex(&[0xde, 0xad]), "dead");
        assert!(unhex("zz").is_err());
        assert!(unhex("abc").is_err());
    }

    #[test]
    fn peek_saved_process_skips_dpapi_for_legacy_envelope() {
        let base = std::env::temp_dir().join(format!("wa-saved-peek-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = crate::paths::VmRoot::new(base.clone());
        let paths = root.session_paths("s1").expect("paths");
        std::fs::create_dir_all(paths.dir()).expect("mkdir");
        // Invalid base64/DPAPI payload proves peek_saved_process does not call DPAPI.
        std::fs::write(
            paths.saved_vm_json(),
            br#"{"windagent_vm_encrypted":true,"data":"!!!"}"#,
        )
        .expect("write");
        assert!(peek_saved_process(&paths).expect("peek").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
