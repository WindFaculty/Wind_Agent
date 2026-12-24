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

/// Yêu cầu tài nguyên một máy ảo. Đổi vCPU/RAM tối đa chỉ áp dụng qua stop +
/// boot lại trên cùng `scratch.img` và `work\`; số vCPU online đổi trực tiếp
/// qua hotplug của guest agent.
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
    /// Cổng TCP host-loopback nhận reverse VNC từ guest (màn hình trực tiếp);
    /// preset `Default` mở thêm đúng cổng này tới gateway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_port: Option<u16>,
    /// Hạn cứng dung lượng `work\` tính bằng MiB; vượt hạn → kill VM (V5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_quota_mib: Option<u64>,
    /// Ảnh scratch mẫu đã bake toolchain (tùy chọn). Vắng mặt thì dùng
    /// `ubuntu-smoke-scratch.ext4` của gói nvx (nvx-init tự nới scratch lúc boot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch_template: Option<std::path::PathBuf>,
    /// Số vCPU online mong muốn sau khi máy ảo boot lại (hotplug); `None` =
    /// boot với toàn bộ `processors`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online_processors: Option<u32>,
    /// Tự co giãn số vCPU online theo tải CPU của tiến trình OpenVMM. Mặc định bật.
    #[serde(default = "default_autoscale_cpu")]
    pub autoscale_cpu: bool,
    /// Tự co giãn RAM theo mẫu 10 s (tăng 512 MiB khi guest thiếu RAM). Mặc định bật.
    #[serde(default = "default_autoscale_memory")]
    pub autoscale_memory: bool,
    /// Dung lượng RAM tối đa (MiB) dự trữ lúc boot để tăng/giảm RAM khi
    /// đang chạy; `None` = không dự trữ (RAM cố định = `memory_mib`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_capacity_mib: Option<u64>,
    /// Cổng TCP host-loopback nhận kết nối ngược của `windagent-guestd`
    /// (daemon dài hạn trong guest); preset `Default` mở thêm đúng cổng này.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guestd_port: Option<u16>,
    /// Phiên có desktop GUI + công cụ GUI cho agent (cần template GUI).
    #[serde(default)]
    pub gui: bool,
}

fn default_autoscale_cpu() -> bool {
    true
}

fn default_autoscale_memory() -> bool {
    true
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
            online_processors: None,
            autoscale_cpu: true,
            autoscale_memory: true,
            memory_capacity_mib: None,
            screen_port: None,
            guestd_port: None,
            gui: false,
        }
    }
}

impl VmSpec {
    /// Kiểm tra cơ bản trước khi boot (phát hiện cấu hình vô lý sớm).
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.processors, 1 | 2 | 4 | 8) {
            return Err(format!(
                "số vCPU không hợp lệ: {} (chỉ nhận 1, 2, 4 hoặc 8)",
                self.processors
            ));
        }
        if let Some(online) = self.online_processors
            && (online == 0 || online > self.processors)
        {
            return Err(format!(
                "số vCPU online không hợp lệ: {online} (phải từ 1 đến {})",
                self.processors
            ));
        }
        if self.memory_mib < 512 || self.memory_mib > 262_144 {
            return Err(format!(
                "RAM không hợp lệ: {} MiB (512..=262144)",
                self.memory_mib
            ));
        }
        if !self.memory_mib.is_multiple_of(128) {
            return Err(format!(
                "RAM không hợp lệ: {} MiB (phải là bội 128 MiB vì guest hotplug theo khối 128 MiB)",
                self.memory_mib
            ));
        }
        if let Some(capacity) = self.memory_capacity_mib
            && (capacity < self.memory_mib || capacity > 262_144 || capacity % 128 != 0)
        {
            return Err(format!(
                "dung lượng RAM tối đa không hợp lệ: {capacity} MiB (bội 128, từ {} đến 262144)",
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

/// Tên mặc định của máy ảo dùng chung (ADR-G7-004).
pub const AGENT_VM_DEFAULT_NAME: &str = "default";
/// Kích thước đĩa mặc định của máy ảo dùng chung (GiB, tệp thưa).
pub const AGENT_VM_DEFAULT_DISK_GIB: u64 = 32;

/// Đặc tả máy ảo dùng chung nhiều agent (ADR-G7-004): 2 vCPU, 4 GiB RAM,
/// đĩa cố định 32 GiB (tệp thưa), root trong guest, mạng mặc định.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentVmSpec {
    pub processors: u32,
    pub memory_mib: u64,
    /// Dung lượng tệp đĩa cố định của máy ảo (GiB, tệp thưa). Không tự nới;
    /// chỉ đổi qua thao tác `resize_disk` tường minh.
    pub disk_gib: u64,
}

impl Default for AgentVmSpec {
    fn default() -> Self {
        Self {
            processors: 2,
            memory_mib: 4096,
            disk_gib: AGENT_VM_DEFAULT_DISK_GIB,
        }
    }
}

impl AgentVmSpec {
    /// Kiểm tra cơ bản (dùng chung luật với [`VmSpec::validate`]).
    pub fn validate(&self) -> Result<(), String> {
        self.vm_spec().validate()
    }

    /// Đặc tả máy ảo NVX dựng từ đặc tả AgentVm: root bật, mạng mặc định;
    /// cổng guestd do tầng host cấp lúc boot (xem `AgentVmService`).
    #[must_use]
    pub fn vm_spec(&self) -> VmSpec {
        VmSpec {
            processors: self.processors,
            memory_mib: self.memory_mib,
            scratch_gib: self.disk_gib,
            root_workload: true,
            network: VmNetworkPreset::Default,
            ..VmSpec::default()
        }
    }

    #[must_use]
    pub fn disk_bytes(&self) -> u64 {
        self.disk_gib * 1024 * 1024 * 1024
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
    fn validate_chi_nhan_vcpu_1_2_4_8() {
        for good in [1u32, 2, 4, 8] {
            let spec = VmSpec {
                processors: good,
                ..VmSpec::default()
            };
            assert!(spec.validate().is_ok(), "{good} phải hợp lệ");
        }
        for bad in [0u32, 3, 5, 6, 7, 16, 64] {
            let spec = VmSpec {
                processors: bad,
                ..VmSpec::default()
            };
            let error = spec.validate().expect_err("phải từ chối");
            assert!(
                error.contains("1, 2, 4 hoặc 8"),
                "thông báo tiếng Việt rõ ràng: {error}"
            );
        }
    }

    #[test]
    fn validate_online_processors_trong_khoang_1_den_processors() {
        let ok = VmSpec {
            processors: 4,
            online_processors: Some(3),
            ..VmSpec::default()
        };
        assert!(ok.validate().is_ok());
        let zero = VmSpec {
            processors: 4,
            online_processors: Some(0),
            ..VmSpec::default()
        };
        assert!(zero.validate().is_err());
        let too_many = VmSpec {
            processors: 4,
            online_processors: Some(5),
            ..VmSpec::default()
        };
        assert!(too_many.validate().is_err());
    }

    #[test]
    fn validate_tu_choi_ram_khong_boi_128() {
        let bad = VmSpec {
            memory_mib: 1000,
            ..VmSpec::default()
        };
        let error = bad.validate().expect_err("1000 MiB không phải bội 128");
        assert!(error.contains("bội 128"), "thông báo rõ: {error}");
        let ok = VmSpec {
            memory_mib: 1024,
            ..VmSpec::default()
        };
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn spec_cu_thieu_field_moi_dung_mac_dinh_autoscale_bat() {
        let mut encoded = serde_json::to_value(VmSpec::default()).expect("serialize");
        let object = encoded.as_object_mut().expect("object");
        object.remove("online_processors");
        object.remove("autoscale_cpu");
        object.remove("autoscale_memory");
        let loaded: VmSpec = serde_json::from_value(encoded).expect("deserialize old spec");
        assert_eq!(loaded.online_processors, None);
        assert!(loaded.autoscale_cpu);
        assert!(loaded.autoscale_memory);
    }

    #[test]
    fn agent_vm_spec_mac_dinh_dung_yeu_cau_g7() {
        let spec = AgentVmSpec::default();
        assert_eq!(spec.processors, 2);
        assert_eq!(spec.memory_mib, 4096);
        assert_eq!(spec.disk_gib, 32);
        assert_eq!(spec.disk_bytes(), 32 * 1024 * 1024 * 1024);
        assert!(spec.validate().is_ok());
        let vm = spec.vm_spec();
        assert_eq!(vm.scratch_gib, 32);
        assert!(vm.root_workload);
        assert_eq!(vm.network, VmNetworkPreset::Default);
        assert!(vm.guestd_port.is_none());
        let bad = AgentVmSpec {
            disk_gib: 0,
            ..AgentVmSpec::default()
        };
        assert!(bad.validate().is_err());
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
