//! Khả năng/giới hạn từng tính năng máy ảo (G6 agent-vm, học từ
//! `Feature{supported, limitation}` của cua). Hàm thuần để test mọi nhánh;
//! UI hiện lý do tiếng Việt thay vì lỗi chung.

use windagent_protocol::v3::{VmFeature, VmFeatureName};
use windagent_vm::{VmNetworkPreset, VmState};

use crate::vm_gui::GuiSessionState;

/// Đầu vào tính danh sách khả năng cho một phiên.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureInputs {
    /// Trạng thái máy ảo hiện tại.
    pub state: VmState,
    /// Phiên đang chạy với root trong guest.
    pub root: bool,
    pub processors: u32,
    pub memory_mib: u64,
    /// Dung lượng RAM tối đa dự trữ lúc boot (MiB); `None` = không dự trữ.
    pub memory_capacity_mib: Option<u64>,
    /// Đặc tả phiên bật desktop GUI.
    pub gui: bool,
    /// Template GUI đã build xong (`windagent_vm::gui_template::template_ready`).
    pub gui_template_ready: bool,
    /// Trạng thái phiên GUI (Xvfb/D-Bus/AT-SPI/openbox/cua-driver) trong guest.
    pub gui_session: GuiSessionState,
    /// x11vnc trong guest đang nối reverse về relay màn hình.
    pub display_connected: bool,
    /// `Some(true)` = daemon guest đã nối; `Some(false)` = bật nhưng chưa nối;
    /// `None` = không bật được trong bản này (thiếu binary daemon…).
    pub guestd: Option<bool>,
    /// Lý do tiếng Việt cụ thể khi guestd không bật/chưa nối (thay lý do mặc định).
    pub guestd_limitation: Option<String>,
    pub network: VmNetworkPreset,
}

fn feature(
    name: VmFeatureName,
    supported: bool,
    active: bool,
    limitation: Option<&str>,
) -> VmFeature {
    VmFeature {
        name,
        supported,
        active,
        limitation: limitation.map(str::to_string),
    }
}

/// Luôn trả đủ 9 [`VmFeatureName`] theo đúng thứ tự enum. `active` chỉ
/// `true` khi máy ảo đang chạy.
#[must_use]
pub fn vm_features(input: &FeatureInputs) -> Vec<VmFeature> {
    let running = input.state == VmState::Running;

    let network_blocks_guestd = matches!(
        input.network,
        VmNetworkPreset::Offline | VmNetworkPreset::ProxyOnly
    );
    let (guestd_supported, guestd_active, guestd_limitation) = if network_blocks_guestd {
        (
            false,
            false,
            Some("Preset mạng này chặn kênh daemon guest".to_string()),
        )
    } else {
        match input.guestd {
            None => (
                false,
                false,
                Some(
                    input
                        .guestd_limitation
                        .clone()
                        .unwrap_or_else(|| "Daemon guest chưa được bật trong bản này".to_string()),
                ),
            ),
            Some(false) => (
                true,
                false,
                Some(
                    input
                        .guestd_limitation
                        .clone()
                        .unwrap_or_else(|| "Daemon guest chưa nối về host".to_string()),
                ),
            ),
            Some(true) => (true, running, None),
        }
    };
    let guestd_limitation = guestd_limitation.as_deref();

    let concurrent_limitation =
        (!guestd_active).then_some("Lệnh trong VM chạy tuần tự (chưa có daemon guest)");

    let capacity = input.memory_capacity_mib.unwrap_or(input.memory_mib);
    let grow_supported = capacity > input.memory_mib;
    let grow_limitation =
        (!grow_supported).then_some("Phiên không dự trữ RAM mở rộng (ram_max_mib)");

    let hotplug_supported = input.processors > 1;
    let hotplug_limitation =
        (!hotplug_supported).then_some("Máy ảo chỉ có 1 vCPU nên không bật/tắt nóng được");

    let display_supported = input.root;
    let display_active = input.root && input.display_connected && running;
    let display_limitation = (!display_supported).then_some("Màn hình cần root trong guest");

    let (gui_supported, gui_active, gui_limitation) = if !input.gui {
        (false, false, "Phiên chưa bật GUI".to_string())
    } else if !input.root {
        (false, false, "GUI cần root trong guest".to_string())
    } else if !input.gui_template_ready {
        (
            false,
            false,
            "Chưa build template GUI (vm/gui_template)".to_string(),
        )
    } else {
        match &input.gui_session {
            GuiSessionState::Off => (true, false, "Phiên GUI chưa được khởi động".to_string()),
            GuiSessionState::Starting => (true, false, "Phiên GUI đang khởi động".to_string()),
            GuiSessionState::Ready => (
                true,
                running,
                if running {
                    String::new()
                } else {
                    "Máy ảo chưa chạy".to_string()
                },
            ),
            GuiSessionState::Failed { message } => {
                (true, false, format!("Phiên GUI lỗi: {message}"))
            }
        }
    };
    let gui_limitation = (!gui_limitation.is_empty()).then_some(gui_limitation.as_str());

    vec![
        feature(
            VmFeatureName::Guestd,
            guestd_supported,
            guestd_active,
            guestd_limitation,
        ),
        feature(
            VmFeatureName::ConcurrentExec,
            guestd_supported,
            guestd_active,
            concurrent_limitation,
        ),
        feature(
            VmFeatureName::MemoryGrow,
            grow_supported,
            grow_supported && running,
            grow_limitation,
        ),
        feature(
            VmFeatureName::MemoryShrink,
            false,
            false,
            Some(
                "Kernel guest chưa bật CONFIG_MEMORY_HOTREMOVE nên chưa giảm được RAM khi đang chạy",
            ),
        ),
        feature(
            VmFeatureName::CpuHotplug,
            hotplug_supported,
            hotplug_supported && running,
            hotplug_limitation,
        ),
        feature(
            VmFeatureName::Display,
            display_supported,
            display_active,
            display_limitation,
        ),
        feature(
            VmFeatureName::GuiTools,
            gui_supported,
            gui_active,
            gui_limitation,
        ),
        feature(
            VmFeatureName::Vsock,
            false,
            false,
            Some("Kernel guest chưa bật CONFIG_VSOCKETS"),
        ),
        feature(VmFeatureName::Root, true, input.root && running, None),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> FeatureInputs {
        FeatureInputs {
            state: VmState::Running,
            root: true,
            processors: 4,
            memory_mib: 4096,
            memory_capacity_mib: Some(8192),
            gui: false,
            gui_template_ready: false,
            gui_session: GuiSessionState::Off,
            display_connected: false,
            guestd: None,
            guestd_limitation: None,
            network: VmNetworkPreset::Default,
        }
    }

    fn find<'a>(features: &'a [VmFeature], name: VmFeatureName) -> &'a VmFeature {
        features
            .iter()
            .find(|feature| feature.name == name)
            .unwrap_or_else(|| panic!("thiếu {name:?}"))
    }

    #[test]
    fn luon_du_9_tinh_nang_dung_thu_tu_enum() {
        let features = vm_features(&base());
        let names: Vec<VmFeatureName> = features.iter().map(|feature| feature.name).collect();
        assert_eq!(
            names,
            vec![
                VmFeatureName::Guestd,
                VmFeatureName::ConcurrentExec,
                VmFeatureName::MemoryGrow,
                VmFeatureName::MemoryShrink,
                VmFeatureName::CpuHotplug,
                VmFeatureName::Display,
                VmFeatureName::GuiTools,
                VmFeatureName::Vsock,
                VmFeatureName::Root,
            ]
        );
    }

    #[test]
    fn guestd_va_concurrent_exec_theo_trang_thai_va_preset_mang() {
        let none = vm_features(&base());
        let guestd = find(&none, VmFeatureName::Guestd);
        assert!(!guestd.supported && !guestd.active);
        assert_eq!(
            guestd.limitation.as_deref(),
            Some("Daemon guest chưa được bật trong bản này")
        );
        let concurrent = find(&none, VmFeatureName::ConcurrentExec);
        assert!(!concurrent.supported && !concurrent.active);
        assert_eq!(
            concurrent.limitation.as_deref(),
            Some("Lệnh trong VM chạy tuần tự (chưa có daemon guest)")
        );

        let not_connected = vm_features(&FeatureInputs {
            guestd: Some(false),
            ..base()
        });
        let guestd = find(&not_connected, VmFeatureName::Guestd);
        assert!(guestd.supported && !guestd.active);
        assert_eq!(
            guestd.limitation.as_deref(),
            Some("Daemon guest chưa nối về host")
        );

        let connected = vm_features(&FeatureInputs {
            guestd: Some(true),
            ..base()
        });
        let guestd = find(&connected, VmFeatureName::Guestd);
        assert!(guestd.supported && guestd.active && guestd.limitation.is_none());
        let concurrent = find(&connected, VmFeatureName::ConcurrentExec);
        assert!(concurrent.supported && concurrent.active && concurrent.limitation.is_none());

        let stopped = vm_features(&FeatureInputs {
            state: VmState::Stopped,
            guestd: Some(true),
            ..base()
        });
        assert!(!find(&stopped, VmFeatureName::Guestd).active);
        assert!(!find(&stopped, VmFeatureName::ConcurrentExec).active);

        for network in [VmNetworkPreset::Offline, VmNetworkPreset::ProxyOnly] {
            let blocked = vm_features(&FeatureInputs {
                guestd: Some(true),
                network,
                ..base()
            });
            let guestd = find(&blocked, VmFeatureName::Guestd);
            assert!(!guestd.supported && !guestd.active);
            assert_eq!(
                guestd.limitation.as_deref(),
                Some("Preset mạng này chặn kênh daemon guest")
            );
            assert!(!find(&blocked, VmFeatureName::ConcurrentExec).supported);
        }
    }

    #[test]
    fn memory_grow_chi_supported_khi_co_du_tru_capacity() {
        let grow = vm_features(&base());
        let memory_grow = find(&grow, VmFeatureName::MemoryGrow);
        assert!(memory_grow.supported && memory_grow.active);

        let no_capacity = vm_features(&FeatureInputs {
            memory_capacity_mib: None,
            ..base()
        });
        let memory_grow = find(&no_capacity, VmFeatureName::MemoryGrow);
        assert!(!memory_grow.supported && !memory_grow.active);
        assert_eq!(
            memory_grow.limitation.as_deref(),
            Some("Phiên không dự trữ RAM mở rộng (ram_max_mib)")
        );

        let equal = vm_features(&FeatureInputs {
            memory_capacity_mib: Some(4096),
            ..base()
        });
        assert!(!find(&equal, VmFeatureName::MemoryGrow).supported);

        let stopped = vm_features(&FeatureInputs {
            state: VmState::Stopped,
            ..base()
        });
        let memory_grow = find(&stopped, VmFeatureName::MemoryGrow);
        assert!(memory_grow.supported && !memory_grow.active);
    }

    #[test]
    fn memory_shrink_va_vsock_luon_khong_ho_tro() {
        let features = vm_features(&base());
        let shrink = find(&features, VmFeatureName::MemoryShrink);
        assert!(!shrink.supported && !shrink.active);
        assert_eq!(
            shrink.limitation.as_deref(),
            Some(
                "Kernel guest chưa bật CONFIG_MEMORY_HOTREMOVE nên chưa giảm được RAM khi đang chạy"
            )
        );
        let vsock = find(&features, VmFeatureName::Vsock);
        assert!(!vsock.supported && !vsock.active);
        assert_eq!(
            vsock.limitation.as_deref(),
            Some("Kernel guest chưa bật CONFIG_VSOCKETS")
        );
    }

    #[test]
    fn cpu_hotplug_can_it_nhat_hai_vcpu() {
        let features = vm_features(&base());
        let hotplug = find(&features, VmFeatureName::CpuHotplug);
        assert!(hotplug.supported && hotplug.active);

        let single = vm_features(&FeatureInputs {
            processors: 1,
            ..base()
        });
        let hotplug = find(&single, VmFeatureName::CpuHotplug);
        assert!(!hotplug.supported && !hotplug.active);
        assert!(hotplug.limitation.is_some());

        let stopped = vm_features(&FeatureInputs {
            state: VmState::Stopped,
            ..base()
        });
        let hotplug = find(&stopped, VmFeatureName::CpuHotplug);
        assert!(hotplug.supported && !hotplug.active);
    }

    #[test]
    fn display_can_root_va_chi_active_khi_guest_da_noi() {
        let features = vm_features(&base());
        let display = find(&features, VmFeatureName::Display);
        assert!(display.supported && !display.active);

        let connected = vm_features(&FeatureInputs {
            display_connected: true,
            ..base()
        });
        let display = find(&connected, VmFeatureName::Display);
        assert!(display.supported && display.active);

        let stopped = vm_features(&FeatureInputs {
            state: VmState::Stopped,
            display_connected: true,
            ..base()
        });
        assert!(!find(&stopped, VmFeatureName::Display).active);

        let no_root = vm_features(&FeatureInputs {
            root: false,
            display_connected: true,
            ..base()
        });
        let display = find(&no_root, VmFeatureName::Display);
        assert!(!display.supported && !display.active);
        assert_eq!(
            display.limitation.as_deref(),
            Some("Màn hình cần root trong guest")
        );
    }

    #[test]
    fn gui_tools_theo_gui_va_template_gui() {
        let off = vm_features(&base());
        let tools = find(&off, VmFeatureName::GuiTools);
        assert!(!tools.supported && !tools.active);
        assert_eq!(tools.limitation.as_deref(), Some("Phiên chưa bật GUI"));

        let no_template = vm_features(&FeatureInputs {
            gui: true,
            gui_template_ready: false,
            ..base()
        });
        let tools = find(&no_template, VmFeatureName::GuiTools);
        assert!(!tools.supported && !tools.active);
        assert_eq!(
            tools.limitation.as_deref(),
            Some("Chưa build template GUI (vm/gui_template)")
        );

        let ready = vm_features(&FeatureInputs {
            gui: true,
            gui_template_ready: true,
            gui_session: GuiSessionState::Ready,
            ..base()
        });
        let tools = find(&ready, VmFeatureName::GuiTools);
        assert!(tools.supported && tools.active);
        assert!(tools.limitation.is_none());

        let no_root = vm_features(&FeatureInputs {
            gui: true,
            gui_template_ready: true,
            root: false,
            gui_session: GuiSessionState::Ready,
            ..base()
        });
        let tools = find(&no_root, VmFeatureName::GuiTools);
        assert!(!tools.supported && !tools.active);
        assert_eq!(
            tools.limitation.as_deref(),
            Some("GUI cần root trong guest")
        );

        let starting = vm_features(&FeatureInputs {
            gui: true,
            gui_template_ready: true,
            gui_session: GuiSessionState::Starting,
            ..base()
        });
        let tools = find(&starting, VmFeatureName::GuiTools);
        assert!(tools.supported && !tools.active);
        assert_eq!(
            tools.limitation.as_deref(),
            Some("Phiên GUI đang khởi động")
        );

        let failed = vm_features(&FeatureInputs {
            gui: true,
            gui_template_ready: true,
            gui_session: GuiSessionState::Failed {
                message: "Xvfb: lỗi".to_string(),
            },
            ..base()
        });
        let tools = find(&failed, VmFeatureName::GuiTools);
        assert!(tools.supported && !tools.active);
        assert_eq!(
            tools.limitation.as_deref(),
            Some("Phiên GUI lỗi: Xvfb: lỗi")
        );
    }

    #[test]
    fn root_supported_luon_va_active_theo_root_va_dang_chay() {
        let features = vm_features(&base());
        let root = find(&features, VmFeatureName::Root);
        assert!(root.supported && root.active);

        let disabled = vm_features(&FeatureInputs {
            root: false,
            ..base()
        });
        let root = find(&disabled, VmFeatureName::Root);
        assert!(root.supported && !root.active);

        let stopped = vm_features(&FeatureInputs {
            state: VmState::Stopped,
            ..base()
        });
        let root = find(&stopped, VmFeatureName::Root);
        assert!(root.supported && !root.active);
    }
}
