//! Kiểm soát nạp máy ảo (G6 agent-vm): quyết định thuần theo bộ nhớ host
//! đo thật và tài nguyên các VM đang chạy trước khi boot, tránh làm host
//! hết RAM hoặc cấp quá 2× số lõi cho vCPU online.
//!
//! Thoát hiểm: đặt `WINDAGENT_VM_ADMISSION=off` để bỏ qua kiểm tra (vẫn ghi
//! log); dùng khi cần gỡ tay trên máy bị đo sai.

use std::fmt;

/// Biến môi trường tắt kiểm soát nạp VM.
pub const ADMISSION_ENV: &str = "WINDAGENT_VM_ADMISSION";

/// Bộ nhớ và số lõi host đo được lúc gọi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostMemory {
    pub total_mib: u64,
    pub available_mib: u64,
    pub logical_cpus: u32,
}

/// Một máy ảo đang chạy của cùng data root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmUsage {
    pub session_id: String,
    /// RAM đang cấp (RAM boot + phần đã cắm, MiB).
    pub memory_mib: u64,
    /// Số vCPU đang online.
    pub vcpus: u32,
}

/// Tài nguyên máy ảo sắp boot (hoặc phần RAM tăng thêm khi tự co giãn).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmRequest {
    pub memory_mib: u64,
    pub vcpus: u32,
}

/// Ngưỡng an toàn; mặc định dự trữ `max(2048 MiB, 10% total)` và tối đa
/// 2× số lõi cho tổng vCPU online.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionPolicy {
    pub reserve_min_mib: u64,
    pub reserve_percent: u64,
    /// Tổng vCPU online tối đa = `max_vcpu_per_cpu × logical_cpus`.
    pub max_vcpu_per_cpu: u32,
    /// Bỏ qua kiểm tra (đặt từ `WINDAGENT_VM_ADMISSION=off`).
    pub bypass: bool,
}

impl Default for AdmissionPolicy {
    fn default() -> Self {
        Self {
            reserve_min_mib: 2048,
            reserve_percent: 10,
            max_vcpu_per_cpu: 2,
            bypass: false,
        }
    }
}

impl AdmissionPolicy {
    /// Đọc thoát hiểm từ biến môi trường; mọi giá trị khác `off` giữ kiểm tra.
    #[must_use]
    pub fn from_env() -> Self {
        let bypass = std::env::var(ADMISSION_ENV)
            .ok()
            .is_some_and(|value| bypass_value(Some(&value)));
        Self {
            bypass,
            ..Self::default()
        }
    }

    /// Ngưỡng RAM dự trữ tối thiểu (MiB).
    #[must_use]
    pub fn reserve_mib(&self, total_mib: u64) -> u64 {
        let percent = total_mib.saturating_mul(self.reserve_percent) / 100;
        percent.max(self.reserve_min_mib)
    }
}

/// `true` khi giá trị biến môi trường tắt kiểm soát (`off`, không phân biệt
/// hoa thường, bỏ khoảng trắng hai đầu).
#[must_use]
pub fn bypass_value(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim().eq_ignore_ascii_case("off"))
}

/// Lý do từ chối nạp VM (thông điệp tiếng Việt đi nguyên văn tới UI/agent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionRefusal {
    pub message: String,
}

impl fmt::Display for AdmissionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AdmissionRefusal {}

/// Rút gọn mã phiên cho thông báo (8 ký tự đầu + dấu ba chấm).
fn short_session_id(session_id: &str) -> String {
    let mut chars = session_id.chars();
    let head: String = chars.by_ref().take(8).collect();
    if chars.next().is_some() || session_id.chars().count() <= 8 {
        format!("{head}…")
    } else {
        head
    }
}

fn holders_by_ram(running: &[VmUsage]) -> String {
    running
        .iter()
        .map(|usage| {
            format!(
                "phiên {} {} MiB",
                short_session_id(&usage.session_id),
                usage.memory_mib
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn holders_by_vcpu(running: &[VmUsage]) -> String {
    running
        .iter()
        .map(|usage| {
            format!(
                "phiên {} {} vCPU",
                short_session_id(&usage.session_id),
                usage.vcpus
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Quyết định cho phép boot/tăng RAM hay từ chối kèm lý do tiếng Việt.
///
/// - RAM: sau khi cấp `request.memory_mib`, RAM khả dụng của host còn phải
///   ≥ dự trữ `max(2048 MiB, 10% total)`.
/// - vCPU: tổng vCPU online các VM đang chạy + `request.vcpus` không được
///   vượt `2 × logical_cpus`.
pub fn admission_decision(
    host: HostMemory,
    running: &[VmUsage],
    request: VmRequest,
    policy: AdmissionPolicy,
) -> Result<(), AdmissionRefusal> {
    if policy.bypass {
        eprintln!(
            "[windagent-vm] bỏ qua kiểm soát nạp VM ({ADMISSION_ENV}=off): cần {} MiB, {} vCPU",
            request.memory_mib, request.vcpus
        );
        return Ok(());
    }
    let reserve = policy.reserve_mib(host.total_mib);
    let remaining = host.available_mib.saturating_sub(request.memory_mib);
    if remaining < reserve {
        let mut message = format!(
            "Không đủ RAM để khởi động máy ảo: cần {} MiB, host còn {} MiB (dự trữ {} MiB).",
            request.memory_mib, host.available_mib, reserve
        );
        if !running.is_empty() {
            message.push_str(&format!(" Đang chạy: {}.", holders_by_ram(running)));
        }
        message.push_str(" Hãy dừng bớt máy ảo.");
        return Err(AdmissionRefusal { message });
    }
    if host.logical_cpus > 0 && request.vcpus > 0 {
        let used_vcpus: u64 = running.iter().map(|usage| u64::from(usage.vcpus)).sum();
        let total_vcpus = used_vcpus.saturating_add(u64::from(request.vcpus));
        let max_vcpus = u64::from(host.logical_cpus) * u64::from(policy.max_vcpu_per_cpu);
        if total_vcpus > max_vcpus {
            let mut message = format!(
                "Không đủ vCPU để khởi động máy ảo: cần {} vCPU, đang cấp {} vCPU nhưng host có {} lõi (tối đa {} vCPU online).",
                request.vcpus, used_vcpus, host.logical_cpus, max_vcpus
            );
            if !running.is_empty() {
                message.push_str(&format!(" Đang chạy: {}.", holders_by_vcpu(running)));
            }
            message.push_str(" Hãy dừng bớt máy ảo.");
            return Err(AdmissionRefusal { message });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(total: u64, available: u64, cpus: u32) -> HostMemory {
        HostMemory {
            total_mib: total,
            available_mib: available,
            logical_cpus: cpus,
        }
    }

    fn usage(id: &str, memory_mib: u64, vcpus: u32) -> VmUsage {
        VmUsage {
            session_id: id.to_string(),
            memory_mib,
            vcpus,
        }
    }

    #[test]
    fn du_ram_va_du_vcpu_thi_cho_boot() {
        let decision = admission_decision(
            host(32768, 16384, 8),
            &[usage("abc-123", 4096, 2)],
            VmRequest {
                memory_mib: 4096,
                vcpus: 2,
            },
            AdmissionPolicy::default(),
        );
        assert!(decision.is_ok(), "{decision:?}");
    }

    #[test]
    fn thieu_ram_bao_ten_phien_dang_giu_va_luong_ram() {
        let running = [
            usage("abc12345-long-session", 4096, 2),
            usage("def67890-long-session", 2048, 1),
        ];
        let refusal = admission_decision(
            host(8192, 3500, 8),
            &running,
            VmRequest {
                memory_mib: 4096,
                vcpus: 2,
            },
            AdmissionPolicy::default(),
        )
        .expect_err("phải từ chối");
        assert!(
            refusal.message.starts_with("Không đủ RAM"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("cần 4096 MiB"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("host còn 3500 MiB"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("dự trữ 2048 MiB"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("phiên abc12345… 4096 MiB"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("phiên def67890… 2048 MiB"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("Hãy dừng bớt máy ảo"),
            "{}",
            refusal.message
        );
    }

    #[test]
    fn du_tru_lay_max_cua_2048_va_10_phan_tram_tong() {
        // Total 65536 → 10% = 6553 MiB lớn hơn 2048.
        let refusal = admission_decision(
            host(65536, 10000, 16),
            &[],
            VmRequest {
                memory_mib: 4096,
                vcpus: 2,
            },
            AdmissionPolicy::default(),
        )
        .expect_err("còn 5904 MiB < dự trữ 6553 MiB");
        assert!(
            refusal.message.contains("dự trữ 6553 MiB"),
            "{}",
            refusal.message
        );
        // Total nhỏ → giữ mức sàn 2048 MiB.
        let ok = admission_decision(
            host(4096, 7000, 4),
            &[],
            VmRequest {
                memory_mib: 4096,
                vcpus: 1,
            },
            AdmissionPolicy::default(),
        );
        assert!(ok.is_ok(), "còn 2904 MiB ≥ 2048 MiB");
    }

    #[test]
    fn qua_vcpu_online_thi_tu_choi() {
        let running = [usage("sess-aaaa", 2048, 4), usage("sess-bbbb", 2048, 4)];
        let refusal = admission_decision(
            host(65536, 65536, 4),
            &running,
            VmRequest {
                memory_mib: 2048,
                vcpus: 2,
            },
            AdmissionPolicy::default(),
        )
        .expect_err("8 + 2 > 2×4");
        assert!(
            refusal.message.starts_with("Không đủ vCPU"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("tối đa 8 vCPU online"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("phiên sess-aaa… 4 vCPU"),
            "{}",
            refusal.message
        );
        assert!(
            refusal.message.contains("Hãy dừng bớt máy ảo"),
            "{}",
            refusal.message
        );

        let ok = admission_decision(
            host(65536, 65536, 4),
            &[usage("sess-aaaa", 2048, 4)],
            VmRequest {
                memory_mib: 2048,
                vcpus: 4,
            },
            AdmissionPolicy::default(),
        );
        assert!(ok.is_ok(), "4 + 4 = 8");
    }

    #[test]
    fn thoat_hiem_bo_qua_kiem_tra() {
        let policy = AdmissionPolicy {
            bypass: true,
            ..AdmissionPolicy::default()
        };
        let decision = admission_decision(
            host(4096, 100, 1),
            &[usage("a", 4096, 8)],
            VmRequest {
                memory_mib: 4096,
                vcpus: 8,
            },
            policy,
        );
        assert!(decision.is_ok(), "{decision:?}");
        assert!(bypass_value(Some("off")));
        assert!(bypass_value(Some(" OFF ")));
        assert!(!bypass_value(Some("on")));
        assert!(!bypass_value(None));
    }

    #[test]
    fn khong_co_phien_dang_chay_thi_thong_bao_khong_liet_ke_holder() {
        let refusal = admission_decision(
            host(8192, 1000, 8),
            &[],
            VmRequest {
                memory_mib: 4096,
                vcpus: 2,
            },
            AdmissionPolicy::default(),
        )
        .expect_err("thiếu RAM");
        assert!(
            !refusal.message.contains("Đang chạy"),
            "{}",
            refusal.message
        );
        assert!(refusal.message.ends_with("Hãy dừng bớt máy ảo."));
    }
}
