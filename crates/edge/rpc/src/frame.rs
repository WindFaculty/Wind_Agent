//! Length-prefixed frames: a little-endian `u32`, then that many bytes.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Reads one frame. `None` at a clean end of stream.
pub async fn read<R: AsyncRead + Unpin>(input: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0u8; 4];
    if input.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut length[1..]).await?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {length} bytes, limit {max}"),
        ));
    }
    let mut body = vec![0u8; length];
    input.read_exact(&mut body).await?;
    Ok(Some(body))
}

pub async fn write<W: AsyncWrite + Unpin>(output: &mut W, body: &[u8]) -> io::Result<()> {
    let length = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame over 4 GiB"))?;
    output.write_all(&length.to_le_bytes()).await?;
    output.write_all(body).await?;
    output.flush().await
}
