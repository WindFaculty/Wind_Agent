//! Local IPC between WindAgent processes: length-prefixed JSON-RPC 2.0 over an
//! authenticated byte stream, with a Windows named-pipe transport.
//!
//! A connection starts with a five-second handshake: the server checks a
//! random one-time token (given to a child process through the stdin
//! [`Bootstrap`] JSON line, never through arguments or the environment) and
//! both sides check the same build id. After the handshake messages are
//! framed as `[u32 big-endian length][JSON-RPC 2.0 UTF-8]`.
//!
//! [`Connection`] runs independent read and write tasks: outbound frames use
//! a bounded queue (1024 frames) and async senders wait when it is full,
//! while inbound requests and notifications use an unbounded queue so a slow
//! handler never blocks responses. Dropping a request future removes its
//! pending entry and sends `$/cancelRequest`; the peer's [`RequestContext`]
//! cancellation token fires.
//!
//! [`Transport`] is any full-duplex `AsyncRead + AsyncWrite` stream. Tests
//! use `tokio::io::duplex` in memory; Windows named pipes (and later Unix
//! sockets) implement the same trait.

mod bootstrap;
mod connection;
mod error;
mod frame;
mod handshake;
mod message;
#[cfg(windows)]
mod pipe;

pub use bootstrap::{Bootstrap, MAX_BOOTSTRAP_LINE_BYTES};
pub use connection::{Connection, Incoming, Notification, RequestContext};
pub use error::{IpcError, Result, RpcError};
pub use frame::{MAX_FRAME_BYTES, decode_frame, encode_frame, read_frame, write_frame};
pub use handshake::{MAX_HANDSHAKE_BYTES, new_token, token_matches};
pub use message::{CANCEL_METHOD, JSONRPC_VERSION, Message, RequestId};
#[cfg(windows)]
pub use pipe::{PipeClient, PipeListener};

use tokio::io::{AsyncRead, AsyncWrite};

/// Outbound queue length per connection; async senders wait when it is full.
pub const OUTBOUND_QUEUE_FRAMES: usize = 1024;

/// Byte stream carrying framed JSON-RPC messages.
pub trait Transport: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Transport for T {}
