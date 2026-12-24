//! Giao thức JSON-RPC 2.0 nội bộ host ↔ `windagent-guest-runtime` (ADR-G7-005).
//!
//! Các kiểu trong module này dùng chung giữa `windagent-guest-runtime` (P4) và
//! proxy phía host (P5). Chúng KHÔNG đăng ký vào bảng phương thức desktop
//! (`ClientMethod`).

pub use windagent_agent_api::guest::*;
