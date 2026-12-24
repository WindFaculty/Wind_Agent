//! G6 · Máy ảo agent (microVM NVX): kiểu giao thức cho việc tạo phiên chạy
//! trong máy ảo và bảng điều khiển máy ảo (ADR-G6-001, DOC-G6-003 đợt V2/V3).
//!
//! Quy ước số: protocol không dùng `f64`; `cpu_percent_x100` là phần trăm
//! CPU nhân 100 (ví dụ 1234 = 12,34%).

pub use windagent_vm_api::*;

pub const VM_STATUS: &str = "vm/status";
pub const VM_STOP: &str = "vm/stop";
pub const VM_KILL: &str = "vm/kill";
pub const VM_RESIZE: &str = "vm/resize";
pub const VM_RESOURCES: &str = "vm/resources";
pub const VM_RESOURCES_SET: &str = "vm/resources_set";
pub const VM_SET_NETWORK: &str = "vm/set_network";
pub const VM_IMPORT: &str = "vm/import";
pub const VM_EXPORT: &str = "vm/export";
pub const VM_DELETE: &str = "vm/delete";
pub const VM_LOG: &str = "vm/log";
pub const VM_RESOLVE_CONFLICT: &str = "vm/resolve_conflict";
pub const VM_LIST: &str = "vm/list";
pub const VM_EXEC_LIST: &str = "vm/exec_list";
pub const VM_EXEC_CANCEL: &str = "vm/exec_cancel";
pub const VM_EXEC_STDIN: &str = "vm/exec_stdin";
pub const VM_PROCESSES: &str = "vm/processes";
pub const VM_CONSOLE: &str = "vm/console";
pub const VM_CHANGES: &str = "vm/changes";
pub const VM_DIFF: &str = "vm/diff";
pub const VM_SYNC_LOG: &str = "vm/sync_log";
pub const VM_DISPLAY_OPEN: &str = "vm/display_open";
pub const VM_DISPLAY_CLOSE: &str = "vm/display_close";
pub const VM_DISPLAY_STATUS: &str = "vm/display_status";
pub const VM_DISPLAY_TICKET: &str = "vm/display_ticket";
pub const VM_DISPLAY_LEASE: &str = "vm/display_lease";
pub const VM_ORPHANS: &str = "vm/orphans";
pub const VM_GUI_TEMPLATE: &str = "vm/gui_template";

// ---- G6 agent-vm · Lệnh mồ côi sau khi nối lại + terminal PTY ----

pub const VM_EXEC_OUTPUT: &str = "vm/exec_output";
pub const VM_EXEC_FORGET: &str = "vm/exec_forget";
pub const VM_TERMINAL_OPEN: &str = "vm/terminal_open";
pub const VM_TERMINAL_READ: &str = "vm/terminal_read";
pub const VM_TERMINAL_WRITE: &str = "vm/terminal_write";
pub const VM_TERMINAL_RESIZE: &str = "vm/terminal_resize";
pub const VM_TERMINAL_CLOSE: &str = "vm/terminal_close";

// ---- G6 V6 · Theo dõi và can thiệp trực tiếp (DOC-G6-004 mục V6) ----

// ---- G6 D2 · Màn hình máy ảo trực tiếp (reverse VNC → WebSocket → noVNC) ----

// ---- G6 agent-vm · Dọn máy ảo mồ côi ----

// ---- G6 agent-vm · Template scratch GUI ----

#[cfg(test)]
mod tests {
    use crate::v3::*;
    use serde_json::json;

    #[test]
    fn vm_settings_cu_thieu_field_moi_van_doc_duoc_va_root_bat_mac_dinh() {
        let loaded: VmSettings = serde_json::from_value(json!({
            "processors": 4,
            "ram_mib": 2048,
            "scratch_gib": 4
        }))
        .expect("old settings");
        assert!(loaded.root_workload, "root mặc định bật cho phiên VM mới");
        assert_eq!(loaded.ram_max_mib, None);
        assert!(VmSettings::default().root_workload);

        let configured: VmSettings = serde_json::from_value(json!({
            "processors": 4,
            "ram_mib": 2048,
            "ram_max_mib": 6144,
            "scratch_gib": 4,
            "root_workload": false
        }))
        .expect("configured");
        assert_eq!(configured.ram_max_mib, Some(SafeU64::new(6144)));
        assert!(!configured.root_workload);
    }

    #[test]
    fn resources_set_memory_va_autoscale_la_truong_tuy_chon() {
        let old: VmResourcesSetParams = serde_json::from_value(json!({
            "session_id": "s1",
            "vcpu": 2
        }))
        .expect("old params");
        assert_eq!(old.memory_mib, None);
        assert_eq!(old.autoscale_memory, None);

        let full: VmResourcesSetParams = serde_json::from_value(json!({
            "session_id": "s1",
            "memory_mib": 3072,
            "autoscale_memory": false
        }))
        .expect("memory params");
        assert_eq!(full.memory_mib, Some(SafeU64::new(3072)));
        assert_eq!(full.autoscale_memory, Some(false));
    }

    #[test]
    fn resources_result_serde_co_du_truong_ram_va_tu_co_gian_ram() {
        let result = VmResourcesResult {
            session_id: SessionId::from("s1"),
            running: true,
            online_vcpu: Some(SafeU64::new(2)),
            max_vcpu: SafeU64::new(4),
            mem_total_mib: Some(SafeU64::new(3072)),
            mem_available_mib: Some(SafeU64::new(1024)),
            mem_target_mib: SafeU64::new(3072),
            mem_min_mib: SafeU64::new(2048),
            mem_capacity_mib: SafeU64::new(8192),
            autoscale_cpu: true,
            autoscale_memory: false,
            disk_total_bytes: None,
            disk_free_bytes: None,
            session_usage: None,
        };
        let value = serde_json::to_value(&result).expect("serialize");
        assert_eq!(value["mem_target_mib"], 3072);
        assert_eq!(value["mem_min_mib"], 2048);
        assert_eq!(value["mem_capacity_mib"], 8192);
        assert_eq!(value["autoscale_memory"], false);
        let back: VmResourcesResult = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, result);
    }
}
