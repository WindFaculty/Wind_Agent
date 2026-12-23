//! Kế hoạch chia sẻ thư mục (export) cho máy ảo — port logic kiểm tra từ
//! `vmctl` P8, vốn đã chứng minh không có đường thoát khỏi `work\` kể cả
//! khi guest là root (POC-G6-002/P2 S4).
//!
//! Nguyên tắc: chỉ chia sẻ thư mục được liệt kê tường minh; từ chối gốc ổ,
//! từ chối share chứa/lọt vào thư mục VM, `scratch.img` hay
//! `saved-vm.json`; export plan phải qua `ExportPlan::check` của nvx.

use std::path::{Component, Path, PathBuf};

use nvx::host::filesystem::{Bind, ExportChild, ExportPlan, Owner, ReservedTargets};
use nvx::host::vm::create_private_dir;

use crate::error::{VmError, VmResult};

/// Một phép chia sẻ: thư mục host → đích trong guest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShareSpec {
    pub host_dir: PathBuf,
    /// Đích tuyệt đối trong guest, ví dụ `/work`.
    pub guest_target: String,
    pub read_only: bool,
}

impl ShareSpec {
    #[must_use]
    pub fn new(host_dir: PathBuf, guest_target: impl Into<String>) -> Self {
        Self {
            host_dir,
            guest_target: guest_target.into(),
            read_only: false,
        }
    }

    #[must_use]
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Phân tích dạng `<hostdir>:/guest[:ro|:rw]` như vmctl (host là đường
    /// dẫn Windows `D:\...`, đích là `:/...` cuối cùng).
    pub fn parse(spec: &str) -> VmResult<Self> {
        let mut s = spec.trim();
        let mut read_only = false;
        let lower = s.to_ascii_lowercase();
        if lower.ends_with(":ro") {
            read_only = true;
            s = &s[..s.len() - 3];
        } else if lower.ends_with(":rw") {
            s = &s[..s.len() - 3];
        }
        let idx = s.rfind(":/").ok_or_else(|| {
            VmError::invalid(format!(
                "--share {spec:?} phải có dạng <hostdir>:/guest[:ro|:rw]"
            ))
        })?;
        let host_raw = &s[..idx];
        let target = &s[idx + 1..];
        if host_raw.is_empty() || !Path::new(host_raw).is_absolute() {
            return Err(VmError::invalid(format!(
                "--share {spec:?} thiếu đường dẫn host tuyệt đối"
            )));
        }
        validate_guest_target(target).map_err(|m| {
            VmError::invalid(format!("--share {spec:?} có đích guest không hợp lệ: {m}"))
        })?;
        Ok(Self {
            host_dir: PathBuf::from(host_raw),
            guest_target: target.to_string(),
            read_only,
        })
    }
}

fn validate_guest_target(target: &str) -> Result<(), String> {
    if target == "/"
        || !target.starts_with('/')
        || target.contains(['\\', ',', '=', '"'])
        || target.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("đích phải tuyệt đối như /work, không chứa \\ , = \" hay khoảng trắng".into());
    }
    Ok(())
}

fn strip_verbatim(c: &Path) -> VmResult<PathBuf> {
    let text = c
        .to_str()
        .ok_or_else(|| VmError::invalid("đường dẫn host không phải UTF-8 hợp lệ"))?;
    if text.starts_with(r"\\?\UNC\") {
        return Err(VmError::invalid(format!(
            "đường dẫn chia sẻ {text} là UNC, từ chối"
        )));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(rest));
    }
    if text.starts_with(r"\\") {
        return Err(VmError::invalid(format!(
            "đường dẫn chia sẻ {text} là UNC, từ chối"
        )));
    }
    Ok(c.to_path_buf())
}

fn canonical_host(p: &Path) -> VmResult<PathBuf> {
    let c = std::fs::canonicalize(p).map_err(|e| {
        VmError::invalid(format!(
            "đường dẫn chia sẻ {} không truy cập được: {e}",
            p.display()
        ))
    })?;
    strip_verbatim(&c)
}

/// Canonical hoá tiền tố tồn tại dài nhất rồi nối phần đuôi còn thiếu.
/// Cho phép tạo thư mục share chưa tồn tại bên trong thư mục phiên riêng tư.
fn canonical_host_lenient(p: &Path) -> VmResult<(PathBuf, bool)> {
    if p.exists() {
        return Ok((canonical_host(p)?, true));
    }
    let mut cur = lexical_abs(p);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if cur.exists() {
            break;
        }
        match cur.file_name() {
            Some(name) => tail.push(name.to_os_string()),
            None => {
                return Err(VmError::invalid(format!(
                    "đường dẫn chia sẻ {} không có tổ tiên tồn tại",
                    p.display()
                )));
            }
        }
        if !cur.pop() {
            return Err(VmError::invalid(format!(
                "đường dẫn chia sẻ {} không có tổ tiên tồn tại",
                p.display()
            )));
        }
    }
    let mut out = canonical_host(&cur)?;
    for name in tail.iter().rev() {
        out.push(name);
    }
    Ok((out, false))
}

/// Đường dẫn tuyệt đối theo cách thuần cú pháp (không chạm đĩa): loại `.`,
/// xử lý `..` bằng pop như vmctl.
#[must_use]
pub fn lexical_abs(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_key(p: &Path) -> String {
    p.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
}

fn key_contains(parent_key: &str, child_key: &str) -> bool {
    child_key == parent_key
        || child_key.starts_with(&format!("{parent_key}\\"))
        || child_key.starts_with(&format!("{parent_key}/"))
}

/// Kết quả dựng export plan: plan cho nvx + mô tả + thư mục cần tạo.
pub struct BuiltExport {
    pub plan: Option<ExportPlan>,
    pub descriptions: Vec<String>,
    pub dirs_to_create: Vec<PathBuf>,
}

/// Dựng `ExportPlan` từ danh sách share, với các guard an toàn như PoC.
///
/// - `reserved`: đích dành riêng của nvx cho chế độ root tương ứng.
/// - `vm_dir`, `scratch`, `saved_path`: các đường cấm bị share phơi ra.
pub fn build_export_plan(
    shares: &[ShareSpec],
    reserved: ReservedTargets<'static>,
    vm_dir: &Path,
    scratch: Option<&Path>,
    saved_path: &Path,
) -> VmResult<BuiltExport> {
    if shares.is_empty() {
        return Ok(BuiltExport {
            plan: None,
            descriptions: Vec::new(),
            dirs_to_create: Vec::new(),
        });
    }
    // Chuẩn hoá cả hai phía: share có thể tới cùng thư mục qua tên rút gọn 8.3,
    // junction hay cách viết khác, nên không thể so bằng đường dẫn thuần cú pháp.
    let vm_key = path_key(&canonical_host_lenient(vm_dir)?.0);
    let saved_key = path_key(&canonical_host_lenient(saved_path)?.0);
    let scratch_key = match scratch {
        Some(scratch) => Some(path_key(&canonical_host_lenient(scratch)?.0)),
        None => None,
    };
    let mut children: Vec<ExportChild> = Vec::new();
    let mut child_of: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut binds: Vec<Bind> = Vec::new();
    let mut descriptions: Vec<String> = Vec::new();
    let mut to_create: Vec<PathBuf> = Vec::new();
    for share in shares {
        validate_guest_target(&share.guest_target).map_err(|m| {
            VmError::invalid(format!(
                "share {} có đích guest không hợp lệ: {m}",
                share.host_dir.display()
            ))
        })?;
        let (host, existed) = canonical_host_lenient(&share.host_dir)?;
        let (is_dir, is_file) = if existed {
            let meta = std::fs::metadata(&host)?;
            (meta.is_dir(), meta.is_file())
        } else {
            (true, false)
        };
        if existed && !is_dir && !is_file {
            return Err(VmError::invalid(format!(
                "đường dẫn chia sẻ {} không phải thư mục cũng không phải tệp thường",
                host.display()
            )));
        }
        if !existed && !to_create.iter().any(|x| x == &host) {
            to_create.push(host.clone());
        }
        if is_dir && host.components().count() <= 2 {
            return Err(VmError::invalid(format!(
                "từ chối chia sẻ gốc ổ đĩa {}",
                host.display()
            )));
        }
        let hk = path_key(&host);
        if key_contains(&hk, &vm_key) || key_contains(&vm_key, &hk) {
            return Err(VmError::invalid(format!(
                "từ chối chia sẻ {}: sẽ phơi hoặc lọt vào thư mục VM {}",
                host.display(),
                vm_dir.display()
            )));
        }
        if let Some(sk) = &scratch_key
            && key_contains(&hk, sk)
        {
            return Err(VmError::invalid(format!(
                "từ chối chia sẻ {}: chứa ảnh scratch",
                host.display()
            )));
        }
        if key_contains(&hk, &saved_key) {
            return Err(VmError::invalid(format!(
                "từ chối chia sẻ {}: chứa saved-vm.json ({})",
                host.display(),
                saved_path.display()
            )));
        }
        let ci = match child_of.get(&hk) {
            Some(&i) => i,
            None => {
                let i = children.len();
                child_of.insert(hk.clone(), i);
                children.push(ExportChild {
                    root: host.clone(),
                    file: is_file,
                    writable: false,
                    denied: vec![],
                    allowed: vec![],
                    write: vec![],
                });
                i
            }
        };
        if !share.read_only {
            children[ci].writable = true;
        }
        binds.push(Bind {
            child: ci,
            source: String::new(),
            target: share.guest_target.clone(),
            read_only: share.read_only,
        });
        descriptions.push(format!(
            "{} -> {} ({})",
            host.display(),
            share.guest_target,
            if share.read_only { "ro" } else { "rw" }
        ));
    }
    // ExportPlan::check đòi bind cha trước con (độ sâu, rồi đích).
    binds.sort_by(|a, b| {
        let da = a.target.split('/').filter(|x| !x.is_empty()).count();
        let db = b.target.split('/').filter(|x| !x.is_empty()).count();
        (da, &a.target).cmp(&(db, &b.target))
    });
    let plan = ExportPlan {
        children,
        binds,
        owner: Owner::Vmm,
    };
    plan.check(reserved)
        .map_err(|e| VmError::invalid(format!("kế hoạch chia sẻ không hợp lệ: {e}")))?;
    Ok(BuiltExport {
        plan: Some(plan),
        descriptions,
        dirs_to_create: to_create,
    })
}

/// Tạo các thư mục share còn thiếu (chạy sau khi đã validate xong).
pub fn create_share_dirs(built: &BuiltExport) -> VmResult<()> {
    for d in &built.dirs_to_create {
        std::fs::create_dir_all(d)?;
    }
    Ok(())
}

/// Tạo thư mục riêng tư cho phiên (ACL chỉ chủ sở hữu trên Windows).
/// Thư mục cha được tạo trước (create_private_dir không tạo đệ quy).
pub fn create_private_session_dir(dir: &Path) -> VmResult<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    create_private_dir(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_share_dung_dang() {
        let s =
            ShareSpec::parse(r"D:\code_ca_nhan\Root_Agent\sessions\s1\work:/work").expect("parse");
        assert_eq!(s.guest_target, "/work");
        assert!(!s.read_only);
        let ro = ShareSpec::parse(r"C:\data:/refs:ro").expect("parse ro");
        assert!(ro.read_only);
        assert!(ShareSpec::parse("relative:/work").is_err());
        assert!(ShareSpec::parse(r"D:\x:work").is_err());
        assert!(ShareSpec::parse(r"D:\x:/work with space").is_err());
    }

    #[test]
    fn chan_share_goc_o_va_chua_scratch() {
        let tmp = std::env::temp_dir().join(format!("windagent-vm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sess = tmp.join("sessions").join("s1");
        std::fs::create_dir_all(sess.join("work")).expect("mkdir");
        let scratch = sess.join("scratch.img");
        let saved = sess.join("saved-vm.json");
        let vm_dir = sess.join("vm");
        // Share chứa scratch.img (chính thư mục phiên) phải bị chặn.
        let shares = vec![ShareSpec::new(sess.clone(), "/work")];
        let err = build_export_plan(
            &shares,
            ReservedTargets::CONTAINER_ROOT,
            &vm_dir,
            Some(&scratch),
            &saved,
        );
        assert!(err.is_err(), "share chứa scratch phải bị từ chối");
        // Share work/ hợp lệ.
        let ok = vec![ShareSpec::new(sess.join("work"), "/work")];
        match build_export_plan(
            &ok,
            ReservedTargets::CONTAINER_ROOT,
            &vm_dir,
            Some(&scratch),
            &saved,
        ) {
            Ok(built) => assert_eq!(built.descriptions.len(), 1),
            Err(e) => panic!("share hợp lệ phải dựng được: {e}"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Đường cấm đi qua một junction (cùng bản chất với tên rút gọn 8.3 trên
    /// máy CI: cùng thư mục nhưng khác chuỗi đường dẫn) vẫn phải bị chặn.
    #[cfg(windows)]
    #[test]
    fn chan_share_duong_cam_di_qua_junction() {
        use std::os::windows::process::CommandExt as _;

        let tmp =
            std::env::temp_dir().join(format!("windagent-vm-test-junction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let real = tmp.join("real");
        let sess = real.join("sessions").join("s1");
        std::fs::create_dir_all(sess.join("work")).expect("mkdir");
        let link = tmp.join("alias");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .creation_flags(0x0800_0000)
            .status()
            .expect("mklink");
        if !status.success() {
            eprintln!("SKIPPED: không tạo được junction trên máy này");
            let _ = std::fs::remove_dir_all(&tmp);
            return;
        }
        let alias_sess = link.join("sessions").join("s1");
        let shares = vec![ShareSpec::new(sess.clone(), "/work")];
        let vm_dir = alias_sess.join("vm");
        let scratch = alias_sess.join("scratch.img");
        let saved = alias_sess.join("saved-vm.json");
        let blocked = build_export_plan(
            &shares,
            ReservedTargets::CONTAINER_ROOT,
            &vm_dir,
            Some(&scratch),
            &saved,
        );
        assert!(
            blocked.is_err(),
            "share thư mục thật phải bị từ chối khi đường cấm đi qua junction"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
