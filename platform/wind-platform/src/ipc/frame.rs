//! Length-prefixed framing for the control channel (WA03.P1.T1).
//!
//! Wire format: a 4-byte big-endian length followed by exactly that many
//! payload bytes. The decoder enforces a hard maximum *before* allocating, so a
//! hostile or corrupt peer can never make the host reserve an unbounded buffer,
//! and a short read is reported as a typed truncation instead of a panic.

use std::io::{Read, Write};

/// Bytes used by the big-endian length prefix.
pub const FRAME_HEADER_BYTES: usize = 4;
/// Default maximum payload accepted on either direction (4 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("frame length {len} exceeds maximum {max}")]
    Oversized { len: usize, max: usize },
    #[error("frame payload must not be empty")]
    Empty,
    #[error("truncated frame: expected {expected} bytes, got {actual}")]
    Truncated { expected: usize, actual: usize },
    #[error("frame I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for FrameError {
    fn from(error: std::io::Error) -> Self {
        FrameError::Io(error.to_string())
    }
}

/// Encode one payload into a length-prefixed frame.
pub fn encode_frame(payload: &[u8], max: usize) -> Result<Vec<u8>, FrameError> {
    if payload.is_empty() {
        return Err(FrameError::Empty);
    }
    if payload.len() > max {
        return Err(FrameError::Oversized {
            len: payload.len(),
            max,
        });
    }
    if payload.len() > u32::MAX as usize {
        return Err(FrameError::Oversized {
            len: payload.len(),
            max: u32::MAX as usize,
        });
    }
    let mut out = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Read one frame. Returns `Ok(None)` on a clean end-of-stream at a frame
/// boundary; a partial header or payload is a [`FrameError::Truncated`].
pub fn read_frame<R: Read>(reader: &mut R, max: usize) -> Result<Option<Vec<u8>>, FrameError> {
    let mut header = [0u8; FRAME_HEADER_BYTES];
    let read = read_full(reader, &mut header)?;
    if read == 0 {
        return Ok(None);
    }
    if read < FRAME_HEADER_BYTES {
        return Err(FrameError::Truncated {
            expected: FRAME_HEADER_BYTES,
            actual: read,
        });
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 {
        return Err(FrameError::Empty);
    }
    if len > max {
        return Err(FrameError::Oversized { len, max });
    }
    let mut payload = vec![0u8; len];
    let read = read_full(reader, &mut payload)?;
    if read < len {
        return Err(FrameError::Truncated {
            expected: len,
            actual: read,
        });
    }
    Ok(Some(payload))
}

/// Write one framed payload.
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8], max: usize) -> Result<(), FrameError> {
    let frame = encode_frame(payload, max)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Fill `buffer`, reporting how many bytes were read. Unlike `read_exact`, a
/// clean EOF before the first byte is not an error (handled by the caller).
fn read_full<R: Read>(reader: &mut R, buffer: &mut [u8]) -> Result<usize, FrameError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(FrameError::Io(error.to_string())),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_preserves_payload() {
        let encoded = encode_frame(b"hello control", DEFAULT_MAX_FRAME_BYTES).unwrap();
        assert_eq!(&encoded[..4], &(13u32).to_be_bytes());
        let mut cursor = Cursor::new(encoded);
        let decoded = read_frame(&mut cursor, DEFAULT_MAX_FRAME_BYTES).unwrap();
        assert_eq!(decoded.as_deref(), Some(&b"hello control"[..]));
        assert!(read_frame(&mut cursor, DEFAULT_MAX_FRAME_BYTES)
            .unwrap()
            .is_none());
    }

    #[test]
    fn oversized_frame_is_rejected_before_reading_body() {
        let mut cursor = Cursor::new((1024u32).to_be_bytes().to_vec());
        let error = read_frame(&mut cursor, 16).unwrap_err();
        assert!(matches!(error, FrameError::Oversized { len: 1024, .. }));
        // Encoding side enforces the same ceiling.
        assert!(matches!(
            encode_frame(&[0u8; 32], 16),
            Err(FrameError::Oversized { .. })
        ));
    }

    #[test]
    fn truncated_and_empty_frames_are_typed_errors() {
        let mut truncated_header = Cursor::new(vec![0u8, 0u8]);
        assert!(matches!(
            read_frame(&mut truncated_header, 64).unwrap_err(),
            FrameError::Truncated { .. }
        ));

        let mut truncated_body = Cursor::new(vec![0u8, 0u8, 0u8, 8u8, 1, 2]);
        assert!(matches!(
            read_frame(&mut truncated_body, 64).unwrap_err(),
            FrameError::Truncated {
                expected: 8,
                actual: 2
            }
        ));

        let mut zero = Cursor::new(0u32.to_be_bytes().to_vec());
        assert!(matches!(
            read_frame(&mut zero, 64).unwrap_err(),
            FrameError::Empty
        ));
    }

    #[test]
    fn write_then_read_over_a_stream() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, b"one", 64).unwrap();
        write_frame(&mut buffer, b"two", 64).unwrap();
        let mut cursor = Cursor::new(buffer);
        assert_eq!(
            read_frame(&mut cursor, 64).unwrap().as_deref(),
            Some(&b"one"[..])
        );
        assert_eq!(
            read_frame(&mut cursor, 64).unwrap().as_deref(),
            Some(&b"two"[..])
        );
    }
}
