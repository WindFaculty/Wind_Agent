//! `windagent-guestd` — daemon dài hạn chạy trong guest microVM (G6 agent-vm).
//!
//! Hiện thực phía guest của giao thức trong `windagent-guestd-proto`: nhận
//! lệnh từ host (nhiều lệnh đồng thời, PTY, tín hiệu, stdin), giữ ledger
//! output có offset để host nối lại sau khi mất kết nối, theo dõi thay đổi
//! tệp bằng inotify và sao chép cây tệp trong guest.
//!
//! Lõi (`ring`, `ledger`, `dirty`, `sync_copy`, `core`, `dispatch`, `conn`)
//! không phụ thuộc hệ điều hành và test được trên Windows với [`Backend`]
//! giả. Phần gọi hệ điều hành Linux nằm trong `platform` và chỉ biên dịch
//! khi `target_os = "linux"`.

pub mod backend;
pub mod conn;
pub mod core;
pub mod dirty;
pub mod dispatch;
pub mod ledger;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod ring;
pub mod sync_copy;
pub mod tunnel;
