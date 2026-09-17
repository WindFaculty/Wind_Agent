//! `wind-integration-mcp` — WA05 MCP integration slice.

pub mod adapter;
pub mod fixture;
pub mod protocol;

pub use adapter::McpAdapter;
pub use fixture::{FixtureMcpServer, McpServer, SharedMcp};
pub use protocol::{McpError, McpManifest, McpToolSchema, MCP_PROTOCOL_VERSION};
