//! Compatibility re-export (P11): foundation ports are owned by
//! `wind-kernel` (clock and id allocation).
//!
//! The legacy `ModelGateway` / `ToolExecutor` / `WorkerClient` traits were
//! deleted at P11: they had no production implementor or caller. Fixture
//! doubles keep their own local traits in `wind-fixtures::legacy`.

pub use wind_kernel::identity::{IdKind, IdSource};
pub use wind_kernel::time::{Clock, SystemClock};
