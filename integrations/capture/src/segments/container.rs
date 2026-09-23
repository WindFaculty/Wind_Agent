//! The segmented media container (WA06.P1.T2).
//!
//! A finalized segment is a self-describing blob: magic, version, codec,
//! audio flag, duration, frame count and the muxed payload. Finalize writes
//! this container; verification decodes it. The format is deterministic so a
//! fixture segment can be decoded independently of the encoder that wrote it.

use crate::encoding::Codec;
use crate::error::CaptureError;

const MAGIC: &[u8; 4] = b"WSEG";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentHeader {
    pub version: u16,
    pub codec: Codec,
    pub has_audio: bool,
    pub duration_ms: u32,
    pub frame_count: u32,
    pub payload_len: u64,
}

fn codec_tag(codec: Codec) -> u8 {
    match codec {
        Codec::H264 => 1,
        Codec::H265 => 2,
        Codec::Av1 => 3,
    }
}

fn codec_from_tag(tag: u8) -> Option<Codec> {
    match tag {
        1 => Some(Codec::H264),
        2 => Some(Codec::H265),
        3 => Some(Codec::Av1),
        _ => None,
    }
}

/// Wrap a muxed payload into a segment container.
pub fn encode(
    codec: Codec,
    has_audio: bool,
    duration_ms: u32,
    frame_count: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_LEN + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.push(codec_tag(codec));
    bytes.push(u8::from(has_audio));
    bytes.extend_from_slice(&duration_ms.to_le_bytes());
    bytes.extend_from_slice(&frame_count.to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

/// Decode a container header and validate its framing.
pub fn decode(bytes: &[u8]) -> Result<SegmentHeader, CaptureError> {
    if bytes.len() < HEADER_LEN {
        return Err(CaptureError::InvalidRequest(
            "segment container is shorter than its header".to_string(),
        ));
    }
    if &bytes[0..4] != MAGIC {
        return Err(CaptureError::InvalidRequest(
            "segment container magic does not match".to_string(),
        ));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != VERSION {
        return Err(CaptureError::InvalidRequest(format!(
            "unsupported segment container version {version}"
        )));
    }
    let codec = codec_from_tag(bytes[6]).ok_or_else(|| {
        CaptureError::InvalidRequest("unknown codec tag in segment container".to_string())
    })?;
    let has_audio = bytes[7] != 0;
    let duration_ms = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let frame_count = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    Ok(SegmentHeader {
        version,
        codec,
        has_audio,
        duration_ms,
        frame_count,
        payload_len: (bytes.len() - HEADER_LEN) as u64,
    })
}

/// Concatenate finalized segment containers into a new one for export. All
/// sources must share the codec; the payload is the ordered concatenation.
pub fn concat(segments: &[Vec<u8>]) -> Result<Vec<u8>, CaptureError> {
    if segments.is_empty() {
        return Err(CaptureError::ExportRejected {
            reason: "no finalized segments to export".to_string(),
        });
    }
    let mut codec = None;
    let mut duration_ms: u32 = 0;
    let mut frame_count: u32 = 0;
    let mut has_audio = false;
    let mut payload = Vec::new();
    for bytes in segments {
        let header = decode(bytes)?;
        if let Some(existing) = codec {
            if existing != header.codec {
                return Err(CaptureError::ExportRejected {
                    reason: "segments use different codecs".to_string(),
                });
            }
        } else {
            codec = Some(header.codec);
        }
        duration_ms = duration_ms.saturating_add(header.duration_ms);
        frame_count = frame_count.saturating_add(header.frame_count);
        has_audio |= header.has_audio;
        payload.extend_from_slice(&bytes[HEADER_LEN..]);
    }
    Ok(encode(
        codec.expect("at least one segment"),
        has_audio,
        duration_ms,
        frame_count,
        &payload,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_container_roundtrips() {
        let encoded = encode(Codec::H265, true, 1_500, 45, b"payload");
        let header = decode(&encoded).unwrap();
        assert_eq!(header.codec, Codec::H265);
        assert!(header.has_audio);
        assert_eq!(header.duration_ms, 1_500);
        assert_eq!(header.frame_count, 45);
        assert_eq!(header.payload_len, 7);
    }

    #[test]
    fn corrupt_containers_are_rejected() {
        assert!(decode(b"nope").is_err());
        let mut bad = encode(Codec::H264, false, 1, 1, b"x");
        bad[0] = b'X';
        assert!(decode(&bad).is_err());
    }

    #[test]
    fn concat_rejects_mixed_codecs() {
        let a = encode(Codec::H264, false, 100, 3, b"aaa");
        let b = encode(Codec::H265, false, 100, 3, b"bbb");
        assert!(concat(&[a.clone(), b]).is_err());
        let merged = concat(&[a.clone(), a]).unwrap();
        let header = decode(&merged).unwrap();
        assert_eq!(header.duration_ms, 200);
        assert_eq!(header.frame_count, 6);
    }
}
