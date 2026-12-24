//! What an agent works with, as tools and other domains see it.
//!
//! - [`tool`] is the contract of a tool: its manifest, the context it runs in,
//!   the registry and the set a program ships. A new tool needs only this.
//! - [`item`] is one entry of a conversation.
//! - [`orchestration`], [`code_graph`], [`lsp`], [`vm_exec`], [`gui_screen`],
//!   [`checkpoint`], [`company_review`] and [`hooks`] are the services a tool may
//!   find bound to its session; the host implements them.
//! - [`guest`] is the protocol with an agent that runs in a virtual machine.

pub mod checkpoint;
pub mod code_graph;
pub mod company_review;
pub mod context_policy;
pub mod error;
pub mod guest;
pub mod guest_worker;
pub mod gui_screen;
mod gui_step;
pub mod hooks;
pub mod item;
pub mod lsp;
pub mod orchestration;
pub mod plan;
mod services;
mod settings;
pub mod sink;
pub mod tool;
pub mod vm_exec;
pub mod wire;

pub use gui_step::{GuiAction, GuiStep};
pub use services::SessionServices;
pub use settings::*;
