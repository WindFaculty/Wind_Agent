//! Framed RPC transport for plugin processes (WA05.P2.T2).
//!
//! A frame is a bounded, length-prefixed message. The transport contract fixes
//! the maximum frame size, the queue depth and the deadline; a process that
//! violates them is closed rather than trusted. Rust-level dylib ABI is *not* a
//! stable plugin contract — only these messages are.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};

use thiserror::Error;

/// Default maximum frame size (64 KiB).
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Default bounded queue depth.
pub const MAX_QUEUE_DEPTH: usize = 64;

/// One framed message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub id: u64,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(id: u64, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            id,
            payload: payload.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    #[error("frame of {size} bytes exceeds the {max}-byte limit")]
    FrameTooLarge { size: usize, max: usize },
    #[error("malformed frame: {0}")]
    Malformed(String),
    #[error("transport queue is full (depth {0})")]
    QueueFull(usize),
    #[error("transport is closed")]
    Closed,
    #[error("transport deadline of {ms} ms exceeded")]
    Timeout { ms: u64 },
    #[error("io error: {0}")]
    Io(String),
}

/// Encode a frame as `[u32 length][u64 id][payload]` (little endian).
pub fn encode_frame(frame: &Frame, max_frame_bytes: usize) -> Result<Vec<u8>, TransportError> {
    let size = 8 + frame.payload.len();
    if size > max_frame_bytes {
        return Err(TransportError::FrameTooLarge {
            size,
            max: max_frame_bytes,
        });
    }
    let mut out = Vec::with_capacity(4 + size);
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&frame.id.to_le_bytes());
    out.extend_from_slice(&frame.payload);
    Ok(out)
}

/// Decode one complete frame; trailing bytes are rejected as malformed.
pub fn decode_frame(bytes: &[u8], max_frame_bytes: usize) -> Result<Frame, TransportError> {
    if bytes.len() < 4 {
        return Err(TransportError::Malformed(
            "missing length prefix".to_string(),
        ));
    }
    let size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if size > max_frame_bytes {
        return Err(TransportError::FrameTooLarge {
            size,
            max: max_frame_bytes,
        });
    }
    if bytes.len() != 4 + size {
        return Err(TransportError::Malformed(format!(
            "expected {} bytes, found {}",
            4 + size,
            bytes.len()
        )));
    }
    if size < 8 {
        return Err(TransportError::Malformed(
            "frame is smaller than its id".to_string(),
        ));
    }
    let id = u64::from_le_bytes([
        bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11],
    ]);
    Ok(Frame {
        id,
        payload: bytes[12..].to_vec(),
    })
}

/// Minimal framed-RPC transport.
pub trait FramedTransport {
    fn send(&mut self, frame: Frame) -> Result<(), TransportError>;
    fn recv(&mut self) -> Result<Frame, TransportError>;
    fn max_frame_bytes(&self) -> usize;
    fn deadline_ms(&self) -> Option<u64>;
}

/// In-memory transport used by the conformance tests.
#[derive(Debug, Clone)]
pub struct MemoryTransport {
    queue: VecDeque<Frame>,
    max_frame_bytes: usize,
    max_queue_depth: usize,
    deadline_ms: Option<u64>,
    closed: bool,
}

impl Default for MemoryTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryTransport {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            max_frame_bytes: MAX_FRAME_BYTES,
            max_queue_depth: MAX_QUEUE_DEPTH,
            deadline_ms: Some(5_000),
            closed: false,
        }
    }

    pub fn with_limits(max_frame_bytes: usize, max_queue_depth: usize) -> Self {
        Self {
            max_frame_bytes,
            max_queue_depth,
            ..Self::new()
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }
}

impl FramedTransport for MemoryTransport {
    fn send(&mut self, frame: Frame) -> Result<(), TransportError> {
        if self.closed {
            return Err(TransportError::Closed);
        }
        let size = 8 + frame.payload.len();
        if size > self.max_frame_bytes {
            return Err(TransportError::FrameTooLarge {
                size,
                max: self.max_frame_bytes,
            });
        }
        if self.queue.len() >= self.max_queue_depth {
            return Err(TransportError::QueueFull(self.max_queue_depth));
        }
        self.queue.push_back(frame);
        Ok(())
    }

    fn recv(&mut self) -> Result<Frame, TransportError> {
        match self.queue.pop_front() {
            Some(frame) => Ok(frame),
            None if self.closed => Err(TransportError::Closed),
            None => Err(TransportError::Timeout {
                ms: self.deadline_ms.unwrap_or(0),
            }),
        }
    }

    fn max_frame_bytes(&self) -> usize {
        self.max_frame_bytes
    }

    fn deadline_ms(&self) -> Option<u64> {
        self.deadline_ms
    }
}

/// Child-process transport over stdio. The host sets the limits; the plugin
/// only speaks frames.
pub struct StdioTransport {
    child: Child,
    max_frame_bytes: usize,
    deadline_ms: Option<u64>,
}

impl StdioTransport {
    pub fn spawn(program: &str, args: &[&str]) -> Result<Self, TransportError> {
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| TransportError::Io(error.to_string()))?;
        Ok(Self {
            child,
            max_frame_bytes: MAX_FRAME_BYTES,
            deadline_ms: Some(30_000),
        })
    }

    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl FramedTransport for StdioTransport {
    fn send(&mut self, frame: Frame) -> Result<(), TransportError> {
        let encoded = encode_frame(&frame, self.max_frame_bytes)?;
        let stdin = self
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| TransportError::Io("child stdin is not piped".to_string()))?;
        stdin
            .write_all(&encoded)
            .map_err(|error| TransportError::Io(error.to_string()))
    }

    fn recv(&mut self) -> Result<Frame, TransportError> {
        let stdout = self
            .child
            .stdout
            .as_mut()
            .ok_or_else(|| TransportError::Io("child stdout is not piped".to_string()))?;
        let mut prefix = [0u8; 4];
        stdout
            .read_exact(&mut prefix)
            .map_err(|error| TransportError::Io(error.to_string()))?;
        let size = u32::from_le_bytes(prefix) as usize;
        if size > self.max_frame_bytes {
            return Err(TransportError::FrameTooLarge {
                size,
                max: self.max_frame_bytes,
            });
        }
        let mut body = vec![0u8; size];
        stdout
            .read_exact(&mut body)
            .map_err(|error| TransportError::Io(error.to_string()))?;
        let mut bytes = prefix.to_vec();
        bytes.extend_from_slice(&body);
        decode_frame(&bytes, self.max_frame_bytes)
    }

    fn max_frame_bytes(&self) -> usize {
        self.max_frame_bytes
    }

    fn deadline_ms(&self) -> Option<u64> {
        self.deadline_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_roundtrip_within_limits() {
        let frame = Frame::new(7, b"hello".to_vec());
        let encoded = encode_frame(&frame, MAX_FRAME_BYTES).unwrap();
        assert_eq!(decode_frame(&encoded, MAX_FRAME_BYTES).unwrap(), frame);
    }

    #[test]
    fn oversized_and_malformed_frames_are_rejected() {
        let big = Frame::new(1, vec![0u8; 32]);
        assert!(matches!(
            encode_frame(&big, 16),
            Err(TransportError::FrameTooLarge { .. })
        ));
        assert!(matches!(
            decode_frame(&[1, 2], MAX_FRAME_BYTES),
            Err(TransportError::Malformed(_))
        ));
        let mut bytes = encode_frame(&Frame::new(1, b"x".to_vec()), MAX_FRAME_BYTES).unwrap();
        bytes.push(0);
        assert!(matches!(
            decode_frame(&bytes, MAX_FRAME_BYTES),
            Err(TransportError::Malformed(_))
        ));
    }

    #[test]
    fn a_bounded_queue_refuses_overflow() {
        let mut transport = MemoryTransport::with_limits(MAX_FRAME_BYTES, 1);
        transport.send(Frame::new(1, b"a".to_vec())).unwrap();
        assert!(matches!(
            transport.send(Frame::new(2, b"b".to_vec())),
            Err(TransportError::QueueFull(1))
        ));
        assert_eq!(transport.recv().unwrap().id, 1);
        transport.close();
        assert!(matches!(transport.recv(), Err(TransportError::Closed)));
    }
}
