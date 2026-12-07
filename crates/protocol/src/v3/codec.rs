//! Async length-prefixed frame codec for the v3 transport.
//!
//! Framing is unchanged from v1/v2: a 4-byte little-endian `u32` byte length
//! followed by the UTF-8 JSON-RPC payload. Limits are measured in bytes and an
//! oversize (or zero-length) frame is an error, never truncated.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Read one frame, or `None` when the reader is at EOF before a length prefix.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0u8; 4];
    if reader.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut length[1..]).await?;
    let size = u32::from_le_bytes(length) as usize;
    if size == 0 || size > max_frame_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {size} is outside 1..={max_frame_bytes}"),
        ));
    }

    let mut body = vec![0u8; size];
    reader.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// Write one frame after validating its size against the negotiated limit.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
    max_frame_bytes: usize,
) -> io::Result<()> {
    if payload.is_empty() || payload.len() > max_frame_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "frame length {} is outside 1..={max_frame_bytes}",
                payload.len()
            ),
        ));
    }
    let length = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame exceeds u32 length"))?;

    writer.write_all(&length.to_le_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = Box::pin(future);
        let waker = Waker::noop();
        let mut context = Context::from_waker(waker);
        loop {
            match Pin::as_mut(&mut future).poll(&mut context) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    /// Yields at most one byte per poll, forcing the codec through partial reads.
    struct OneByteReader {
        data: Vec<u8>,
        position: usize,
    }

    impl AsyncRead for OneByteReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _context: &mut Context<'_>,
            buffer: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.position >= self.data.len() {
                return Poll::Ready(Ok(()));
            }
            let end = (self.position + 1).min(self.data.len());
            buffer.put_slice(&self.data[self.position..end]);
            self.position = end;
            Poll::Ready(Ok(()))
        }
    }

    fn framed(payload: &[u8]) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        wire.extend_from_slice(payload);
        wire
    }

    #[test]
    fn reads_frames_across_partial_reads_and_reports_eof() {
        let wire = framed(br#"{"jsonrpc":"2.0"}"#);
        let mut reader = OneByteReader {
            data: wire,
            position: 0,
        };
        let frame = block_on(read_frame(&mut reader, 64)).unwrap().unwrap();
        assert_eq!(frame, br#"{"jsonrpc":"2.0"}"#);
        assert!(block_on(read_frame(&mut reader, 64)).unwrap().is_none());
    }

    #[test]
    fn rejects_zero_length_and_oversize_frames() {
        let mut empty = OneByteReader {
            data: 0u32.to_le_bytes().to_vec(),
            position: 0,
        };
        assert_eq!(
            block_on(read_frame(&mut empty, 64)).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let mut oversize = OneByteReader {
            data: framed(&[b'x'; 65]),
            position: 0,
        };
        assert_eq!(
            block_on(read_frame(&mut oversize, 64)).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn writes_length_prefix_and_rejects_unusable_sizes() {
        let mut wire = Vec::new();
        block_on(write_frame(&mut wire, br#"{"ok":true}"#, 64)).unwrap();
        assert_eq!(&wire[..4], &(11u32).to_le_bytes());
        assert_eq!(&wire[4..], br#"{"ok":true}"#);

        let mut sink = Vec::new();
        assert_eq!(
            block_on(write_frame(&mut sink, b"", 64))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            block_on(write_frame(&mut sink, &[b'x'; 65], 64))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
