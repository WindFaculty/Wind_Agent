//! The segmented media container (WA06.P1.T2).
//!
//! A finalized segment is one of two things, and this module is where the two
//! are told apart:
//!
//! * the **synthetic contract segment** this module writes — magic, version,
//!   codec, audio flag, duration, frame count and the muxed payload. It is
//!   deterministic, so a fixture segment decodes independently of whatever
//!   wrote it, and `tests/system/recording/gates.rs` and the in-crate tests
//!   round-trip it.
//! * a **finished real container** an external muxer produced (H.264/AAC MP4,
//!   MKV). Its structure belongs to the native muxer and the pinned FFmpeg is
//!   its only accepted oracle (invariant 9, `ARCHITECTURE.md:31`), so nothing
//!   here parses it — this module only decides whether the bytes are one.
//!
//! The distinction is the whole point of [`sniff`] and [`validate`]: invariant 9
//! says a `.wseg` file is never reported as a decodable video, and the failure
//! that actually happened was the mirror image — a real MP4 published *wrapped*
//! in a `WSEG`, which `ffprobe` cannot read and which this crate used to call
//! finalized.

use crate::encoding::Codec;
use crate::error::CaptureError;
use crate::segments::disk::SegmentFormat;

const MAGIC: &[u8; 4] = b"WSEG";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 16;
/// ISO base media file format: a leading box whose type is `ftyp`.
const MP4_BRAND: &[u8; 4] = b"ftyp";
/// Matroska/EBML: the first four bytes of every EBML stream.
const MKV_MAGIC: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];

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

/// The name a [`SegmentFormat`] is recorded under in a manifest.
pub fn format_name(format: SegmentFormat) -> &'static str {
    match format {
        SegmentFormat::Wseg => "wseg",
        SegmentFormat::Mp4 => "mp4",
        SegmentFormat::Mkv => "mkv",
    }
}

/// The format a manifest record's free-form `container` names, or `None` for a
/// name this build does not understand (which is a refusal, never a guess).
///
/// `fmp4` is the fragmented MP4 the encoder probe declares
/// (`encoding/mod.rs:31`); it is the same container family as `mp4`, so the real
/// capture path's record classifies without touching `encoding/`.
pub fn format_of(name: &str) -> Option<SegmentFormat> {
    match name {
        "wseg" | "seg" => Some(SegmentFormat::Wseg),
        "mp4" | "fmp4" => Some(SegmentFormat::Mp4),
        "mkv" => Some(SegmentFormat::Mkv),
        _ => None,
    }
}

/// The container a segment's published bytes actually carry, by magic.
///
/// Invariant 9 turns on this. The internal framing magic only ever claims to be
/// the internal framing, and a real container is reported as *itself* so no
/// caller can wrap it in a `WSEG` and publish the result as video.
///
/// Ceiling: this reads the magic only. An ISO-BMFF file that leads with a `free`
/// or `skip` box instead of `ftyp` sniffs as unrecognised, which is a refusal,
/// not a misreading — every muxer this crate drives writes `ftyp` first.
pub fn sniff(bytes: &[u8]) -> Option<SegmentFormat> {
    if bytes.len() >= HEADER_LEN && &bytes[0..4] == MAGIC {
        return Some(SegmentFormat::Wseg);
    }
    if bytes.len() >= 8 && &bytes[4..8] == MP4_BRAND {
        return Some(SegmentFormat::Mp4);
    }
    if bytes.starts_with(&MKV_MAGIC) {
        return Some(SegmentFormat::Mkv);
    }
    None
}

/// Whether these bytes carry the internal framing. Invariant 9 in one call: a
/// real recording must answer `false` whatever any metadata claims about it.
pub fn is_wseg(bytes: &[u8]) -> bool {
    matches!(sniff(bytes), Some(SegmentFormat::Wseg))
}

/// Validate published bytes against the format the manifest record declares.
///
/// The record's `container` is a claim; the bytes are the fact, and the two must
/// agree. A `WSEG` record must carry a decodable `WSEG`, a real-container record
/// must carry that container, and a record naming a container this build does
/// not know is refused rather than trusted — fail-closed, because the whole
/// reason this check exists is that a record once described an MP4 file holding
/// a `WSEG`.
///
/// The sha256 recorded by finalize is the rest of the integrity story; a real
/// container's internal structure is not parsed here on purpose (invariant 9
/// names FFmpeg as its only accepted oracle, and this crate cannot reach it).
pub fn validate(bytes: &[u8], declared: Option<SegmentFormat>) -> Result<(), CaptureError> {
    let Some(declared) = declared else {
        return Err(CaptureError::InvalidRequest(
            "segment record names no container this build understands".to_string(),
        ));
    };
    match sniff(bytes) {
        Some(SegmentFormat::Wseg) if declared == SegmentFormat::Wseg => decode(bytes).map(|_| ()),
        Some(SegmentFormat::Wseg) => Err(CaptureError::InvalidRequest(format!(
            "segment record declares {} but the bytes carry the internal WSEG framing",
            format_name(declared),
        ))),
        Some(found) if found == declared => Ok(()),
        Some(found) => Err(CaptureError::InvalidRequest(format!(
            "segment record declares {} but the bytes are {}",
            format_name(declared),
            format_name(found),
        ))),
        None => Err(CaptureError::InvalidRequest(
            "segment bytes carry no recognised container magic".to_string(),
        )),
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
///
/// **Only the internal `WSEG` framing is concatenable here, and a real container
/// is refused by name.** A finished MP4 cannot be joined by copying payloads:
/// the result would be neither a real MP4 nor a `WSEG`, and invariant 9
/// (`ARCHITECTURE.md:31`) refuses to publish that as a decodable video. So the
/// refusal covers a mix *and* a set of purely real sources, for the same reason —
/// `media::export_master` (the concat demuxer, behind the pinned FFmpeg) is the
/// only path that can actually produce a master from real segments, and it does
/// not live behind this port.
pub fn concat(segments: &[Vec<u8>]) -> Result<Vec<u8>, CaptureError> {
    if segments.is_empty() {
        return Err(CaptureError::ExportRejected {
            reason: "no finalized segments to export".to_string(),
        });
    }
    for (index, bytes) in segments.iter().enumerate() {
        match sniff(bytes) {
            Some(SegmentFormat::Wseg) => {}
            Some(found) => {
                let reason = format!(
                    "source {index} is a real {} container, not the internal WSEG framing: \
                     concatenating payloads is not a remux, so this mix cannot be \
                     exported here — export the master with media::export_master",
                    format_name(found),
                );
                return Err(CaptureError::ExportRejected { reason });
            }
            None => {
                let reason = format!("source {index} has no recognised container magic");
                return Err(CaptureError::ExportRejected { reason });
            }
        }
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

    /// The minimum bytes an ISO-BMFF file leads with: a box size then `ftyp`.
    fn mp4_bytes() -> Vec<u8> {
        // Eight, not four: the brand is written at 4..8, so a four-byte buffer
        // panics on the slice rather than producing a file to sniff.
        let mut bytes = vec![0u8; 8];
        bytes[4..8].copy_from_slice(MP4_BRAND);
        bytes.extend_from_slice(b"isom");
        bytes.extend_from_slice(&[0u8; 32]);
        bytes
    }

    #[test]
    fn a_real_container_sniffs_as_itself_and_never_as_a_wseg() {
        let mp4 = mp4_bytes();
        assert_eq!(sniff(&mp4), Some(SegmentFormat::Mp4));
        assert!(!is_wseg(&mp4));
        // And the reverse: our own framing is only ever our own framing.
        let framed = encode(Codec::H264, false, 1, 1, b"x");
        assert_eq!(sniff(&framed), Some(SegmentFormat::Wseg));
        assert!(is_wseg(&framed));

        let mut mkv = MKV_MAGIC.to_vec();
        mkv.extend_from_slice(&[0u8; 12]);
        assert_eq!(sniff(&mkv), Some(SegmentFormat::Mkv));

        assert_eq!(sniff(b"nothing here"), None);
    }

    /// The defect: a record declaring a real container whose bytes carry the
    /// internal framing is the exact shape that published an unreadable MP4.
    #[test]
    fn validate_refuses_a_record_that_contradicts_its_bytes() {
        let framed = encode(Codec::H264, false, 100, 3, b"payload");
        assert!(validate(&framed, Some(SegmentFormat::Wseg)).is_ok());
        assert!(validate(&framed, Some(SegmentFormat::Mp4)).is_err());

        let mp4 = mp4_bytes();
        assert!(validate(&mp4, Some(SegmentFormat::Mp4)).is_ok());
        assert!(validate(&mp4, Some(SegmentFormat::Wseg)).is_err());

        // Unknown declared container: fail closed, never guessed.
        assert!(validate(&mp4, None).is_err());
        assert!(validate(b"junk", Some(SegmentFormat::Mp4)).is_err());
    }

    /// A finished MP4 cannot be joined by copying payloads, so a mixed set is
    /// refused *by name* and pointed at the remux that can do it.
    #[test]
    fn concat_refuses_a_real_container_by_name() {
        let framed = encode(Codec::H264, false, 100, 3, b"aaa");
        let error = concat(&[framed.clone(), mp4_bytes()]).unwrap_err();
        let CaptureError::ExportRejected { reason } = error else {
            panic!("a real container must be refused by name, not silently dropped");
        };
        assert!(reason.contains("real mp4"), "{reason}");
        assert!(reason.contains("media::export_master"), "{reason}");

        // A set of purely real sources is refused for the same reason.
        assert!(matches!(
            concat(&[mp4_bytes(), mp4_bytes()]),
            Err(CaptureError::ExportRejected { .. })
        ));
        // The synthetic-only path is untouched.
        assert!(concat(&[framed.clone(), framed]).is_ok());
    }

    #[test]
    fn container_names_round_trip_and_fmp4_is_the_mp4_family() {
        for format in [SegmentFormat::Wseg, SegmentFormat::Mp4, SegmentFormat::Mkv] {
            assert_eq!(format_of(format_name(format)), Some(format));
        }
        // What `Codec::container()` hands `begin` for the real capture path.
        assert_eq!(format_of("fmp4"), Some(SegmentFormat::Mp4));
        assert_eq!(format_of("unknown"), None);
    }
}
