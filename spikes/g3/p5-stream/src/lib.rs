//! P5: OpenAI-compatible Chat Completions streaming adapter (PoC).

pub mod client;
#[cfg(windows)]
pub mod cred;
pub mod error;
mod sse;

pub use client::{ChatClient, ChatEvent, ChatMessage, ChatRequest, Usage};
pub use error::ChatError;
