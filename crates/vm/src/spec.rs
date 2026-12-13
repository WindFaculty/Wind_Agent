//! Đặc tả máy ảo áp dụng cho một phiên và bản ghi cấu hình đã lưu
//! (`vm.json`, không chứa bí mật — capability nằm ở `saved-vm.json`).

use serde::{Deserialize, Serialize};

/// Preset mạng của máy ảo (khớp `VmNetworkPreset` trong protocol v3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VmNetworkPreset {
    /// Egress mở ra Internet, chặn dải LAN/metadata/loopback-host;
    /// chỉ cổng gateway của phiên (+DNS) được ra host loopback. (mặc định)
    #[default]
    Default,
    /// Chỉ ra được qua proxy endpoint của host; mọi egress khác bị chặn.
    /// NVX không cho gộp proxy với egress-mở + deny-rule nên đổi preset
    /// này cần stop/boot lại máy ảo.
    ProxyOnly,
    /// Không có đường mạng nào ra ngoài (chỉ mạng nội bộ của guest).
    Offline,
}

impl VmNetworkPreset {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ProxyOnly => "proxy_only",
            Self::Offline => "offline",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "default" => Some(Self::Default),
            "proxy_only" | "proxy-only" => Some(Self::ProxyOnly),
            "offline" => Some(Self::Offline),
            _ => None,
        }
    }
}

/// Yêu cầu tài nguyên một máy ảo. Đổi vCPU/RAM chỉ áp dụng qua stop + boot
/// lại trên cùng `scratch.img` và `work\` (nvx không có balloon/hot-resize).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmSpec {
    pub processors: u32,
    pub memory_mib: u64,
    /// Kích thước scratch khi tạo mới (tệp thưa, GiB). Chỉ dùng lúc tạo;
    /// phiên đã có scratch sẽ giữ nguyên kích thước đó.
    pub scratch_gib: u64,
    /// Chạy workload bằng root trong guest nhờ bản vá `root-workload`
    /// (cần gói runtime biến thể có initramfs đã vá). Mặc định tắt.
    pub root_workload: bool,
    pub network: VmNetworkPreset,
    /// Cổng TCP trên host-loopback mà guest được phép nối tới (gateway của
    /// phiên ở đợt V4). `None` = không mở cổng gateway nào ngoài DNS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_port: Option<u16>,
    /// Cổng proxy của host cho preset `ProxyOnly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_port: Option<u16>,
    /// Hạn cứng dung lượng `work\` tính bằng MiB; vượt hạn → kill VM (V5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_quota_mib: Option<u64>,
    /// Ảnh scratch mẫu đã bake toolchain (tùy chọn). Vắng mặt thì dùng
    /// `ubuntu-smoke-scratch.ext4` của gói nvx rồi `resize2fs` trong guest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch_template: Option<std::path::PathBuf>,
}

impl Default for VmSpec {
    fn default() -> Self {
        Self {
            processors: 2,
            memory_mib: 4096,
            scratch_gib: 8,
            root_workload: false,
            network: VmNetworkPreset::Default,
            gateway_port: None,
            proxy_port: None,
            work_quota_mib: None,
            scratch_template: None,
        }
    }
}

impl VmSpec {
    /// Kiểm tra cơ bản trước khi boot (phát hiện cấu hình vô lý sớm).
    pub fn validate(&self) -> Result<(), String> {
        if self.processors == 0 || self.processors > 64 {
            return Err(format!(
                "số vCPU không hợp lệ: {} (1..=64)",
                self.processors
            ));
        }
        if self.memory_mib < 512 || self.memory_mib > 262_144 {
            return Err(format!(
                "RAM không hợp lệ: {} MiB (512..=262144)",
                self.memory_mib
            ));
        }
        if self.scratch_gib == 0 || self.scratch_gib > 1024 {
            return Err(format!(
                "kích thước scratch không hợp lệ: {} GiB (1..=1024)",
                self.scratch_gib
            ));
        }
        if self.network == VmNetworkPreset::ProxyOnly && self.proxy_port.is_none() {
            return Err("preset proxy_only cần cổng proxy của host".to_string());
        }
        Ok(())
    }

    #[must_use]
    pub fn scratch_bytes(&self) -> u64 {
        self.scratch_gib * 1024 * 1024 * 1024
    }
}

/// Trạng thái một máy ảo nhìn từ host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmState {
    Creating,
    Running,
    Stopped,
    Attaching,
    Error,
    /// Chưa từng tạo máy ảo cho phiên này.
    NotCreated,
}

impl VmState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Attaching => "attaching",
            Self::Error => "error",
            Self::NotCreated => "not_created",
        }
    }
}

/// Bản ghi cấu hình đã áp dụng, lưu ở `vm.json` cạnh capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmSessionRecord {
    pub session_id: String,
    pub spec: VmSpec,
    /// Mô tả chính sách mạng đã dựng (để chẩn đoán).
    #[serde(default)]
    pub network_desc: String,
    /// Các share đã đăng ký: "<host> -> /work (rw)".
    #[serde(default)]
    pub shares: Vec<String>,
    /// Share có cấu trúc để boot lại/resize không mất cấu hình.
    #[serde(default)]
    pub share_specs: Vec<crate::export::ShareSpec>,
    /// Scratch đã phải resize trong guest ở lần boot đầu (cờ nội bộ).
    #[serde(default)]
    pub scratch_resized: bool,
}

/// Ảnh chụp trạng thái để UI/hiển thị.
#[derive(Debug, Clone)]
pub struct VmStatus {
    pub session_id: String,
    pub state: VmState,
    pub pid: Option<u32>,
    /// % CPU của tiến trình OpenVMM tính trên một lõi (ước lượng từ hai mẫu).
    pub cpu_percent: Option<f64>,
    pub ram_bytes: Option<u64>,
    pub scratch_used_bytes: Option<u64>,
    pub work_used_bytes: Option<u64>,
    pub preset: VmNetworkPreset,
    pub root: bool,
    pub message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_mac_dinh_hop_le() {
        assert!(VmSpec::default().validate().is_ok());
        let bad = VmSpec {
            processors: 0,
            ..VmSpec::default()
        };
        assert!(bad.validate().is_err());
        let proxy = VmSpec {
            network: VmNetworkPreset::ProxyOnly,
            ..VmSpec::default()
        };
        assert!(proxy.validate().is_err());
        let proxy_ok = VmSpec {
            proxy_port: Some(18080),
            ..proxy
        };
        assert!(proxy_ok.validate().is_ok());
    }

    #[test]
    fn preset_roundtrip() {
        for p in [
            VmNetworkPreset::Default,
            VmNetworkPreset::ProxyOnly,
            VmNetworkPreset::Offline,
        ] {
            assert_eq!(VmNetworkPreset::parse(p.as_str()), Some(p));
        }
    }
}
