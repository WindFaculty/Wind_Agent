//! Virtual machines of a profile: one per session or one shared by many agents,
//! their screens, features and activity log.

use std::ops::Deref;
use std::sync::Arc;

use crate::sessions::Sessions;

pub mod activity;
pub mod agent;
pub mod autoscale;
pub mod display;
pub mod features;
pub mod guestd;
pub mod gui;
pub mod host;
pub mod service;
pub mod session;

/// The virtual machines and everything below them.
pub struct Machines {
    pub(crate) layer: Arc<Sessions>,
    /// Nhật ký hoạt động của máy chủ và các máy ảo trong hồ sơ này.
    pub vm_activities: Arc<windagent_vm_activity::ActivityStore>,
    /// Dịch vụ máy ảo agent (G6, ADR-G6-001).
    pub vm: Arc<service::VmService>,
    /// Proxy phía host cho các phiên chạy trong máy ảo dùng chung (G7 P5).
    pub vm_sessions: Arc<session::VmSessionManager>,
}

impl Deref for Machines {
    type Target = Arc<Sessions>;

    fn deref(&self) -> &Arc<Sessions> {
        &self.layer
    }
}
