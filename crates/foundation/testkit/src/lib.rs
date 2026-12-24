//! Shared test helpers. This crate is a dev-dependency only and must not depend
//! on agent, gateway, runtime-host or protocol crates.

pub mod git;
pub mod http;
pub mod mock;
pub mod temp;
pub mod wait;

pub use git::{git_repo, git_repo_on_main, git_repo_with_config};
pub use http::TestServer;
pub use mock::{
    MockProvider, MockStep, ScriptedProviderState, ToolCallSpec, start_scripted_provider, tool,
};
pub use temp::TempDir;
pub use wait::{wait_for_value, wait_until, wait_until_or_panic};
