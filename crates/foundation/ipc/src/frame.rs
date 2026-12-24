//! Four-byte big-endian length framing around JSON-RPC 2.0 messages.
//!
//! The convention follows `windagent-guestd-proto` (big-endian length before
//! JSON), with one length because JSON-RPC carries the whole message. A frame
//! larger than [`MAX_FRAME_BYTES`] is refused before allocating its payload.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::IpcError;
use crate::message::Message;

/// Both ends are the same build and have proved who they are, so the limit only
/// stops a broken length. It has to hold a picture, a file on its way into a
/// machine or the output of a command in one message.
pub const MAX_FRAME_BYTES: usize = 128 * 1024 * 1024;

/// Encodes one complete frame: `[u32 BE length][JSON payload]`.
pub fn encode_frame(message: &Message) -> Result<Vec<u8>, IpcError> {
    let payload = serde_json::to_vec(&message.to_value())?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge {
            size: payload.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    let length = u32::try_from(payload.len()).map_err(|_| IpcError::FrameTooLarge {
        size: payload.len(),
        max: MAX_FRAME_BYTES,
    })?;
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Decodes one complete frame (header and payload, no trailing bytes).
pub fn decode_frame(frame: &[u8]) -> Result<Message, IpcError> {
    if frame.len() < 4 {
        return Err(IpcError::InvalidFrame(
            "frame shorter than the 4-byte length".into(),
        ));
    }
    let length = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge {
            size: length,
            max: MAX_FRAME_BYTES,
        });
    }
    if frame.len() - 4 != length {
        return Err(IpcError::InvalidFrame(
            "frame length does not match its header".into(),
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&frame[4..])?;
    Message::from_value(value)
}

/// Reads one length-prefixed JSON-RPC message.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Message, IpcError> {
    let mut header = [0u8; 4];
    read_exact_or_closed(reader, &mut header).await?;
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge {
            size: length,
            max: MAX_FRAME_BYTES,
        });
    }
    let mut payload = vec![0u8; length];
    read_exact_or_closed(reader, &mut payload).await?;
    let value: serde_json::Value = serde_json::from_slice(&payload)?;
    Message::from_value(value)
}

/// Writes one length-prefixed JSON-RPC message and flushes it.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Message,
) -> Result<(), IpcError> {
    let frame = encode_frame(message)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_exact_or_closed<R: AsyncRead + Unpin>(
    reader: &mut R,
    buffer: &mut [u8],
) -> Result<(), IpcError> {
    match reader.read_exact(buffer).await {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Err(IpcError::Closed),
        Err(error) => Err(IpcError::Io(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frame_roundtrip_and_lengths() {
        let message = Message::request(1, "echo", Some(json!({"text": "xin chào"})));
        let bytes = encode_frame(&message).expect("encode");
        let length = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        assert_eq!(bytes.len(), 4 + length);
        assert_eq!(decode_frame(&bytes).expect("decode"), message);
    }

    #[test]
    fn oversize_headers_are_refused_before_reading_payload() {
        let mut frame = ((MAX_FRAME_BYTES as u32) + 1).to_be_bytes().to_vec();
        frame.push(0);
        assert!(matches!(
            decode_frame(&frame),
            Err(IpcError::FrameTooLarge { .. })
        ));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let mut reader = frame.as_slice();
            assert!(matches!(
                read_frame(&mut reader).await,
                Err(IpcError::FrameTooLarge { .. })
            ));
        });
    }

    #[test]
    fn bad_json_and_trailing_bytes_are_rejected() {
        let message = Message::response(1, json!(true));
        let mut bytes = encode_frame(&message).expect("encode");
        bytes.push(0);
        assert!(matches!(
            decode_frame(&bytes),
            Err(IpcError::InvalidFrame(_))
        ));
        let bad = [0, 0, 0, 2, b'{', b'}'];
        assert!(matches!(
            decode_frame(&bad),
            Err(IpcError::InvalidMessage(_))
        ));
    }
}
