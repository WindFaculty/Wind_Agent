use crate::ErrorCode;
use std::io::{self, Read, Write};

pub trait FrameTransport {
    fn max_frame_bytes(&self) -> usize;
    fn set_max_frame_bytes(&mut self, limit: usize);
    fn read_frame(&mut self) -> io::Result<Option<Vec<u8>>>;
    fn write_frame(&mut self, payload: &[u8]) -> io::Result<()>;
}

pub fn validate_frame_len(len: usize, max_bytes: usize) -> Result<(), ErrorCode> {
    if len == 0 || len > max_bytes {
        Err(ErrorCode::InvalidResponse)
    } else {
        Ok(())
    }
}

pub fn encode_frame(payload: &[u8], max_bytes: usize) -> Result<Vec<u8>, ErrorCode> {
    validate_frame_len(payload.len(), max_bytes)?;
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

pub struct StdioFrameTransport<R, W> {
    reader: R,
    writer: W,
    max_frame_bytes: usize,
}

impl<R: Read, W: Write> StdioFrameTransport<R, W> {
    pub fn new(reader: R, writer: W, max_frame_bytes: usize) -> Self {
        Self {
            reader,
            writer,
            max_frame_bytes,
        }
    }
}

impl<R: Read, W: Write> FrameTransport for StdioFrameTransport<R, W> {
    fn max_frame_bytes(&self) -> usize {
        self.max_frame_bytes
    }

    fn set_max_frame_bytes(&mut self, limit: usize) {
        self.max_frame_bytes = limit;
    }

    fn read_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut length = [0u8; 4];
        if self.reader.read(&mut length[..1])? == 0 {
            return Ok(None);
        }
        self.reader.read_exact(&mut length[1..])?;
        let size = u32::from_le_bytes(length) as usize;
        if validate_frame_len(size, self.max_frame_bytes).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "frame size out of bounds",
            ));
        }
        let mut body = vec![0u8; size];
        self.reader.read_exact(&mut body)?;
        Ok(Some(body))
    }

    fn write_frame(&mut self, payload: &[u8]) -> io::Result<()> {
        let framed = encode_frame(payload, self.max_frame_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame size out of bounds"))?;
        self.writer.write_all(&framed)?;
        self.writer.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn stdio_transport_round_trips_and_rejects_oversized_frames() {
        let mut wire = Vec::new();
        {
            let mut tx = StdioFrameTransport::new(Cursor::new(Vec::<u8>::new()), &mut wire, 64);
            tx.write_frame(br#"{"ok":true}"#).unwrap();
            assert!(tx.write_frame(&[b'a'; 65]).is_err());
        }
        let mut rx = StdioFrameTransport::new(Cursor::new(wire), Vec::<u8>::new(), 64);
        assert_eq!(rx.read_frame().unwrap().unwrap(), br#"{"ok":true}"#);
        assert!(rx.read_frame().unwrap().is_none());

        let mut bad = Vec::new();
        bad.extend_from_slice(&(65u32).to_le_bytes());
        bad.extend_from_slice(&[b'x'; 65]);
        let mut bad_rx = StdioFrameTransport::new(Cursor::new(bad), Vec::<u8>::new(), 64);
        assert_eq!(
            bad_rx.read_frame().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
